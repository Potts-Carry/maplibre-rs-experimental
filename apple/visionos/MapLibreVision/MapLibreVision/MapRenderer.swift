import ARKit
import CompositorServices
import Metal
import QuartzCore
import os
import SwiftUI
import simd

/// Drives the compositor frame loop: per frame it places the scene for the current mode and,
/// hands all eye poses to the map together and presents their completed textures.
final class MapRenderer {
    static let spaceID = "map"

    private let layerRenderer: LayerRenderer
    private let device: MTLDevice
    private let arSession = ARKitSession()
    private let worldTracking = WorldTrackingProvider()
    private let modeStore = MapModeStore.shared
    private let gestures = MapGestures()
    private let replay: FlightReplay
    private let requestControls: @Sendable () -> Void
    private var flightCamera = FlightCamera()
    private var trackOverlay: TrackOverlayRenderer?
    private var flightHUD: FlightHUDRenderer?
    private var flightSymbols: FlightSymbolRenderer?
    private var replayEnded = false
    private var placement: MapPlacement
    #if DEBUG
    private var zoomStress: MapZoomStress? = ProcessInfo.processInfo.arguments.contains("--zoom-stress-nyc") ? .init() : nil
    #endif
    private var map: OpaquePointer?
    /// Size the map was created at, so a later layer of the same size can take it over.
    private var mapSize = (width: 0, height: 0)
    /// The map and the viewpoint of a compositor layer that was invalidated. Changing the
    /// room's immersion recreates the layer; without this the next layer would build a
    /// second map beside the first and start its viewpoint from the table again, so a
    /// flight that crosses the immersion threshold would never arrive.
    private static var parked: (map: OpaquePointer, width: Int, height: Int, placement: MapPlacement)?
    /// The map's own queue; copies and presentation committed on it run after the map's
    /// draws without a wait on the CPU.
    private var mapQueue: MTLCommandQueue?
    private let eyeTargets = MapEyeTargets()
    private let recoveryQueue: MTLCommandQueue?
    #if DEBUG
    private var simulateRenderFailure = ProcessInfo.processInfo.arguments.contains("--simulate-render-failure-once")
    #endif
    private static var loggedProjection = false
    private var placedFromHead = false
    private var stats = FrameStats()
    private let trace = FrameTraceRecorder()
    private var skippedFrames = 0
    /// Frames the GPU may still be drawing while the next is encoded. Without a bound the
    /// CPU runs ahead until the queue holds its limit of command buffers and Metal blocks
    /// inside the map's encoding, past the compositor's patience.
    private let framesInFlight = DispatchSemaphore(value: MapRenderer.maxFramesInFlight)
    private static let maxFramesInFlight = 2
    /// Tiles are requested this far beyond each eye's frustum, so a turn of the head finds
    /// them loaded.
    private static let requestOverscan: Float = 1.5
    /// Bytes `--memory-cap N` (megabytes) pretends are the most the process may still take.
    private static let memoryCap: UInt64 = {
        let arguments = ProcessInfo.processInfo.arguments
        if let index = arguments.firstIndex(of: "--memory-cap"), index + 1 < arguments.count,
           let megabytes = UInt64(arguments[index + 1])
        {
            return megabytes << 20
        }
        return UInt64.max
    }()
    private var lastAvailableMemory: UInt64 = 0

    init(layerRenderer: LayerRenderer, replay: FlightReplay, requestControls: @escaping @Sendable () -> Void = {}) {
        self.replay = replay
        self.requestControls = requestControls
        self.layerRenderer = layerRenderer
        device = layerRenderer.device
        recoveryQueue = layerRenderer.device.makeCommandQueue()
        if let entry = modeStore.takeEntry() {
            placement = MapPlacement(viewpoint: .above(entry.anchor, height: entry.height))
        } else if let parked = MapRenderer.parked {
            placement = parked.placement
            placedFromHead = true
        } else {
            var anchor = MapAnchor.innsbruck
            #if DEBUG
            if zoomStress != nil { anchor = MapZoomStress.anchor }
            #endif
            placement = MapPlacement(
                viewpoint: Viewpoint.above(anchor, height: modeStore.initialHeight))
        }
    }

    private func prepareFlightOverlay(enabled: Bool) {
        guard enabled else {
            trackOverlay = nil
            flightHUD = nil
            flightSymbols = nil
            return
        }
        guard trackOverlay == nil else { return }
        do {
            trackOverlay = try TrackOverlayRenderer(device: device)
            flightHUD = try FlightHUDRenderer(device: device)
            flightSymbols = try FlightSymbolRenderer(device: device)
        } catch { maplibre_visionos_note("Flight overlay unavailable: \(error)") }
    }

    func start() {
        layerRenderer.onSpatialEvent = { [weak self] events in
            guard let self else {
                return
            }
            gestures.handle(events)
        }
        Task {
            do {
                try await arSession.run([worldTracking])
            } catch {
                print("world tracking unavailable: \(error)")
            }
        }
        let thread = Thread { [self] in renderLoop() }
        thread.name = "maplibre render"
        thread.start()
    }

    private func renderLoop() {
        var lastState = layerRenderer.state
        while true {
            let state = layerRenderer.state
            if state != lastState {
                let line = "layer renderer state \(lastState) -> \(state)"
                print(line)
                maplibre_visionos_note(line)
                lastState = state
            }
            switch state {
            case .invalidated:
                if let map {
                    MapRenderer.parked = (map, mapSize.width, mapSize.height, placement)
                    maplibre_visionos_note("layer invalidated: map parked for the next layer")
                }
                map = nil
                return
            case .paused:
                layerRenderer.waitUntilRunning()
            default:
                // The render thread has no run loop to drain its autorelease pool, so
                // without a pool per frame every Metal object a frame autoreleases stays
                // until the thread ends, and the footprint climbs for as long as the map
                // is looked at.
                autoreleasepool {
                    renderFrame()
                }
            }
        }
    }

    private func ensureMap(width: Int, height: Int) -> OpaquePointer? {
        if let map {
            return map
        }
        if let parked = MapRenderer.parked, parked.width == width, parked.height == height {
            MapRenderer.parked = nil
            map = parked.map
            mapSize = (width, height)
            if let raw = maplibre_visionos_command_queue(parked.map) {
                mapQueue = Unmanaged<AnyObject>.fromOpaque(raw).takeUnretainedValue() as? MTLCommandQueue
            }
            maplibre_visionos_note("map taken over by the new compositor layer")
            return map
        }
        guard let url = Bundle.main.url(forResource: "style", withExtension: "json"),
              let style = try? String(contentsOf: url, encoding: .utf8)
        else {
            print("style.json missing from the bundle")
            return nil
        }
        let cache = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)
            .first?.appendingPathComponent("maplibre-tiles").path
        map = maplibre_visionos_create(style, UInt32(width), UInt32(height), cache)
        mapSize = (width, height)
        if map == nil {
            print("maplibre_visionos_create failed")
            maplibre_visionos_note("maplibre_visionos_create failed")
        }
        if let map { trace.enable(map) }
        if let map, let raw = maplibre_visionos_command_queue(map) {
            mapQueue = Unmanaged<AnyObject>.fromOpaque(raw).takeUnretainedValue() as? MTLCommandQueue
        }
        if mapQueue == nil {
            maplibre_visionos_note("the map's command queue is unavailable")
        }
        return map
    }

    /// Wall-clock cost of the frames since the last report, to tell a CPU-bound frame loop
    /// from tiles that arrive late.
    private struct FrameStats {
        var frames = 0
        var total = 0.0
        var render = 0.0
        var copy = 0.0
        var longest = 0.0
        var late = 0
        var since = CACurrentMediaTime()
        static let reportEvery = 90
        static let reportAfterSeconds = 1.0
        static let budget = 1.0 / 90.0

        mutating func add(total: Double, render: Double, copy: Double, gpuAllocated: Int, availableMB: UInt64) {
            frames += 1
            self.total += total
            self.render += render
            self.copy += copy
            longest = max(longest, total)
            if total > FrameStats.budget {
                late += 1
            }
            let now = CACurrentMediaTime()
            let elapsed = now - since
            // A slow frame loop would otherwise go unreported for as long as it takes to
            // collect the frames.
            if frames == FrameStats.reportEvery || elapsed >= FrameStats.reportAfterSeconds {
                let frames = Double(self.frames)
                let ms = { (seconds: Double) in String(format: "%.2f", seconds * 1000 / frames) }
                let memory = FrameStats.memoryMB()
                let footprint = String(format: "%.0f", memory.footprint)
                let heap = String(format: "%.0f", memory.heap)
                let gpu = String(format: "%.0f", Double(gpuAllocated) / 1_048_576)
                let line = "frame time ms: total \(ms(self.total)) render \(ms(self.render)) copy \(ms(self.copy)) longest \(String(format: "%.2f", longest * 1000)) late \(late)/\(self.frames) over \(String(format: "%.1f", elapsed)) s footprint \(footprint) MB heap \(heap) MB gpu \(gpu) MB avail \(availableMB) MB"
                print(line)
                maplibre_visionos_note(line)
                self = FrameStats()
            }
        }

        /// Resident memory as the system's memory limit counts it, and the part of it that
        /// is the process's own heap; the rest is textures, buffers and the compositor's
        /// surfaces.
        static func memoryMB() -> (footprint: Double, heap: Double) {
            var info = task_vm_info_data_t()
            var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
            let result = withUnsafeMutablePointer(to: &info) {
                $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                    task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
                }
            }
            guard result == KERN_SUCCESS else { return (.nan, .nan) }
            return (Double(info.phys_footprint) / 1_048_576, Double(info.internal) / 1_048_576)
        }
    }

    private func renderFrame() {
        guard let frame = layerRenderer.queryNextFrame() else {
            skippedFrames += 1
            if skippedFrames == 1 || skippedFrames % 300 == 0 {
                print("no frame from the compositor (\(skippedFrames) so far)")
            }
            return
        }
        let waitStart = CACurrentMediaTime()
        framesInFlight.wait()
        let queueWait = CACurrentMediaTime() - waitStart
        var completionOwnsPermit = false
        defer {
            if !completionOwnsPermit { framesInFlight.signal() }
        }
        var renderSeconds = 0.0
        var copySeconds = 0.0
        frame.startUpdate()
        frame.endUpdate()
        guard let timing = frame.predictTiming() else {
            return
        }
        LayerRenderer.Clock().wait(until: timing.optimalInputTime)
        // The wait paces the loop; the work of the frame starts here.
        let frameStart = CACurrentMediaTime()
        let deadline = MapRenderer.seconds(LayerRenderer.Clock().now.duration(to: timing.renderingDeadline))
        frame.startSubmission()
        // A frame without a drawable is skipped without ending its submission, as the
        // Compositor Services sample does; ending it aborts the process.
        guard let drawable = frame.queryDrawable() else {
            print("no drawable for the frame")
            return
        }
        let presentation = MapRenderer.seconds(
            LayerRenderer.Clock.Instant.epoch.duration(to: drawable.frameTiming.presentationTime))
        let deviceAnchor = worldTracking.queryDeviceAnchor(atTimestamp: presentation)
        drawable.deviceAnchor = deviceAnchor

        let firstTexture = drawable.colorTextures[0]
        let candidate = ensureMap(width: firstTexture.width, height: firstTexture.height)
        guard let queue = mapQueue ?? recoveryQueue, let commandBuffer = queue.makeCommandBuffer() else {
            maplibre_visionos_note("no command buffer available; compositor frame skipped")
            return
        }
        commandBuffer.addCompletedHandler { [framesInFlight] _ in framesInFlight.signal() }
        completionOwnsPermit = true
        guard let map = candidate else {
            present(drawable, on: commandBuffer, frame: frame)
            return
        }
        let head = deviceAnchor.map { anchor -> SIMD3<Double> in
            let column = anchor.originFromAnchorTransform.columns.3
            return SIMD3<Double>(Double(column.x), Double(column.y), Double(column.z))
        } ?? SIMD3<Double>(0, 0, 0)
        let elevationAt: (MapAnchor) -> Double? = { position in
            let value = Double(maplibre_visionos_terrain_elevation(map, position.latitude, position.longitude))
            return value.isFinite && (-500...9000).contains(value) ? value : nil
        }
        let controls = modeStore.takeControls(isGlobe: placement.isTableObject,
                                              tilt: placement.sceneTilt, limited: placement.tiltWasLimited)
        let headMatrix = deviceAnchor?.originFromAnchorTransform ?? matrix_identity_float4x4
        placement.updateViewRay(origin: head, direction: -SIMD3<Double>(
            Double(headMatrix.columns.2.x), Double(headMatrix.columns.2.y), Double(headMatrix.columns.2.z)))
        let eyePositions = drawable.views.map { view -> SIMD3<Double> in
            let transform = headMatrix * view.transform
            return SIMD3<Double>(SIMD3<Float>(transform.columns.3.x, transform.columns.3.y, transform.columns.3.z))
        }
        placement.updateEyes(eyePositions)
        gestures.updateContext(
            head: head, right: SIMD3<Double>(SIMD3<Float>(headMatrix.columns.0.x, headMatrix.columns.0.y, headMatrix.columns.0.z)),
            up: SIMD3<Double>(SIMD3<Float>(headMatrix.columns.1.x, headMatrix.columns.1.y, headMatrix.columns.1.z)), isGlobe: placement.isTableObject)
        let inputs = gestures.take()
        if inputs.contains(where: \.navigates) || controls.begin || controls.tilt != nil || controls.level {
            replay.navigate()
        }
        replay.advanceReturn()
        if replay.frame().view == .free { flightCamera.detach(placement: &placement) }
        if controls.begin { placement.beginTilt(elevation: elevationAt) }
        if let tilt = controls.tilt { placement.setTilt(tilt, elevation: elevationAt) }
        if controls.end { placement.endTilt() }
        if controls.level { placement.levelView(elevation: elevationAt) }
        if !placedFromHead, let deviceAnchor {
            placedFromHead = true
            let transform = deviceAnchor.originFromAnchorTransform
            let forward = -SIMD3<Double>(SIMD3<Float>(transform.columns.2.x, transform.columns.2.y, transform.columns.2.z))
            placement.placeInView(origin: head, direction: forward)
            maplibre_visionos_note("globe placed at the initial viewing center")
        }
        if let request = modeStore.takeFlightRequest() {
            placement.fly(to: request.height, at: presentation, viewer: head)
        }
        let immersionChange = placement.advance(at: presentation)
        // What the system would still let the process take; the map keeps its drapes and
        // requests within it. `--memory-cap N` pretends only N megabytes are left, so the
        // simulator can show the map living within a headset's limit.
        let reported = UInt64(os_proc_available_memory())
        let footprintMB = FrameStats.memoryMB().footprint
        let footprint = footprintMB.isFinite ? UInt64(max(0, footprintMB) * 1_048_576) : 0
        let available = min(MapMemoryBudget.available(reported: reported, footprint: footprint), MapRenderer.memoryCap)
        maplibre_visionos_set_available_memory(map, available)
        lastAvailableMemory = available
        maplibre_visionos_set_opaque_environment(map, placement.immersion == .full)
        let replayFrame = replay.frame()
        prepareFlightOverlay(enabled: replayFrame.enabled)
        let atEnd = replayFrame.track.map { replayFrame.elapsed >= $0.duration } ?? false
        if atEnd, !replayEnded {
            maplibre_visionos_note("Flight playback reached the final recorded observation at \(replayFrame.elapsed) seconds")
        }
        replayEnded = atEnd
        if replayFrame.following, let observation = replayFrame.observation {
            flightCamera.update(observation, placement: &placement, head: head,
                forward: -SIMD3<Double>(SIMD3<Float>(headMatrix.columns.2.x, headMatrix.columns.2.y, headMatrix.columns.2.z)),
                view: replayFrame.view, revision: replayFrame.cameraRevision, generation: replayFrame.generation)
            if !flightCamera.isBoarding { replay.boarded(revision: replayFrame.cameraRevision) }
        } else if !replayFrame.following { flightCamera.detach(placement: &placement) }
        for input in inputs { placement.apply(input, elevation: elevationAt) }
        #if DEBUG
        if let stressInput = zoomStress?.input(at: presentation, height: placement.viewpoint.height,
                                               origin: head, focus: placement.current.translation) {
            placement.apply(stressInput)
        }
        #endif
        placement.constrainCamera(eyes: eyePositions, elevation: elevationAt)
        let scenePose = placement.current.worldFromScene()
        var worldFromScene = simd_float4x4(columns: (
            SIMD4<Float>(scenePose.columns.0), SIMD4<Float>(scenePose.columns.1),
            SIMD4<Float>(scenePose.columns.2), SIMD4<Float>(scenePose.columns.3)))
        let anchor = placement.anchor
        var replayDestination: MapPlacement?
        if replayFrame.following, replayFrame.playing,
           let future = replayFrame.track?.sample(at: replayFrame.elapsed + 3 * replayFrame.rate) {
            var camera = flightCamera
            var destinationPlacement = placement
            camera.update(future, placement: &destinationPlacement, head: head, forward: [0, 0, -1],
                          view: replayFrame.view, revision: replayFrame.cameraRevision, generation: replayFrame.generation)
            replayDestination = destinationPlacement
        }
        let destination = replayDestination?.current.worldFromScene() ?? placement.destination()?.worldFromScene()
        let prefetchAnchor = replayDestination?.anchor ?? anchor
        var prefetchFromScene = simd_float4x4(columns: (
            SIMD4<Float>(destination?.columns.0 ?? SIMD4<Double>(1, 0, 0, 0)),
            SIMD4<Float>(destination?.columns.1 ?? SIMD4<Double>(0, 1, 0, 0)),
            SIMD4<Float>(destination?.columns.2 ?? SIMD4<Double>(0, 0, 1, 0)),
            SIMD4<Float>(destination?.columns.3 ?? SIMD4<Double>(0, 0, 0, 1))))
        let hasPrefetch = destination != nil
        let originFromDevice = deviceAnchor?.originFromAnchorTransform ?? matrix_identity_float4x4
        let depthRange = drawable.depthRange
        let near = depthRange.y
        // A compositor that reprojects reports no far plane; the map's fallback puts one far
        // enough out that the flat map meets the sky at the horizon.
        let far = depthRange.x.isFinite && depthRange.x > near ? depthRange.x : Float.infinity

        // Every eye's pose and frustum, laid out flat so the C structs can point into them.
        var matrices: [Float] = []
        var tangents: [Float] = []
        for (index, view) in drawable.views.enumerated() {
            let worldFromEye = originFromDevice * view.transform
            for column in [worldFromEye.columns.0, worldFromEye.columns.1, worldFromEye.columns.2, worldFromEye.columns.3] {
                matrices.append(contentsOf: [column.x, column.y, column.z, column.w])
            }
            // Mixed immersion forbids reading a view's tangents; the projection the compositor
            // computes carries the same frustum, and its x and y rows read back as tangents.
            let projection = drawable.computeProjection(viewIndex: index)
            tangents.append(contentsOf: [
                (1 - projection.columns.2.x) / projection.columns.0.x,
                (1 + projection.columns.2.x) / projection.columns.0.x,
                (1 + projection.columns.2.y) / projection.columns.1.y,
                (1 - projection.columns.2.y) / projection.columns.1.y,
            ])
            if !MapRenderer.loggedProjection {
                MapRenderer.loggedProjection = true
                let maps = drawable.views.map { "\($0.textureMap.textureIndex)/\($0.textureMap.sliceIndex)" }
                let usage = drawable.colorTextures[index].usage
                let depthUsage = drawable.depthTextures.first?.usage.rawValue ?? 0
                print("drawable \(firstTexture.width)x\(firstTexture.height) depth usage \(depthUsage)")
                print("compositor views \(drawable.views.count) colour textures \(drawable.colorTextures.count) depth textures \(drawable.depthTextures.count) texture/slice \(maps) depthRange \(depthRange) projection z row \(projection.columns.2.z) \(projection.columns.3.z) colour usage \(usage.rawValue) stereo recovery enabled")
            }
        }
        guard let colors = eyeTargets.colors(for: drawable, device: device) else {
            present(drawable, on: commandBuffer, frame: frame)
            return
        }
        let depths = eyeTargets.depths()
        let group = Array(drawable.views.indices)
        let renderStart = CACurrentMediaTime()
        let result: UnsafeRawPointer? = withUnsafePointer(to: &worldFromScene) { scenePointer in
            scenePointer.withMemoryRebound(to: Float.self, capacity: 16) { sceneFloats in
              withUnsafePointer(to: &prefetchFromScene) { prefetchPointer in
               prefetchPointer.withMemoryRebound(to: Float.self, capacity: 16) { prefetchFloats in
                matrices.withUnsafeBufferPointer { matrixBuffer in
                    tangents.withUnsafeBufferPointer { tangentBuffer in
                        // The words stand up to the room, on the table as in the open: from
                        // above, the globe's own up turns over as the gaze crosses its middle.
                        var placementC = MaplibreVisionOSPlacement(
                            anchor_latitude: anchor.latitude,
                            anchor_longitude: anchor.longitude,
                            anchor_altitude_meters: anchor.altitudeMeters,
                            world_from_scene: sceneFloats,
                            symbol_up: MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD,
                            symbol_up_direction: (0, 1, 0))
                        var prefetchC = MaplibreVisionOSPlacement(
                            anchor_latitude: prefetchAnchor.latitude,
                            anchor_longitude: prefetchAnchor.longitude,
                            anchor_altitude_meters: prefetchAnchor.altitudeMeters,
                            world_from_scene: prefetchFloats,
                            symbol_up: placementC.symbol_up,
                            symbol_up_direction: placementC.symbol_up_direction)
                        var eyes = group.map { index -> MaplibreVisionOSEye in
                            let color: MTLTexture? = colors[index]
                            let depth = depths[index]
                            return MaplibreVisionOSEye(
                                world_from_eye: matrixBuffer.baseAddress! + 16 * index,
                                tangents: tangentBuffer.baseAddress! + 4 * index,
                                near: near,
                                far: far,
                                color_texture: color.map { UnsafeRawPointer(Unmanaged.passUnretained($0 as AnyObject).toOpaque()) },
                                depth_texture: depth.map { UnsafeRawPointer(Unmanaged.passUnretained($0 as AnyObject).toOpaque()) })
                        }
                        return eyes.withUnsafeMutableBufferPointer { eyeBuffer in
                            withUnsafePointer(to: &prefetchC) { prefetchPlacement -> UnsafeRawPointer? in
                                #if DEBUG
                                if simulateRenderFailure && eyeTargets.hasPresentedFrame {
                                    simulateRenderFailure = false
                                    maplibre_visionos_note("simulated renderer failure; preserving stereo frame")
                                    return nil
                                }
                                #endif
                                return maplibre_visionos_render_frame(
                                    map, &placementC, hasPrefetch ? prefetchPlacement : nil,
                                    eyeBuffer.baseAddress, UInt32(eyeBuffer.count),
                                    MapRenderer.requestOverscan, presentation)
                            }
                        }
                    }
                }
               }
              }
            }
        }
        if let selection = inputs.compactMap(\.selection).last, let eye = drawable.views.first {
            modeStore.showSelection(selectLabel(selection, worldFromEye: originFromDevice * eye.transform,
                projection: drawable.computeProjection(viewIndex: 0), map: map))
            requestControls()
        }
        renderSeconds += CACurrentMediaTime() - renderStart
        if result != nil {
            if replayFrame.enabled, let track = replayFrame.track {
                trackOverlay?.draw(track: track, observation: replayFrame.observation, placement: placement,
                    drawable: drawable, head: originFromDevice, colors: colors, depths: depths, command: commandBuffer,
                    fpv: replayFrame.view == .fpv, elapsed: replayFrame.elapsed, generation: replayFrame.generation)
            }
            eyeTargets.publish()
        } else {
            maplibre_visionos_note("stereo frame failed; presenting the last complete frame")
        }
        let traceFrame = trace.frame(map)
        trace.watch(commandBuffer, frame: traceFrame, start: frameStart, deadline: deadline)
        let copyStart = CACurrentMediaTime()
        present(drawable, on: commandBuffer, frame: frame, replayFrame: replayFrame,
                head: originFromDevice, terrainValid: result != nil)
        copySeconds = CACurrentMediaTime() - copyStart
        trace.cpu(map, frame: traceFrame, "queue-wait", seconds: queueWait)
        trace.cpu(map, frame: traceFrame, "map-render-call", seconds: renderSeconds)
        // Encoding the copy and overlays is CPU time; their GPU time comes from the completion.
        trace.cpu(map, frame: traceFrame, "copy-encode", seconds: copySeconds)
        if let immersionChange { modeStore.showImmersion(immersionChange) }
        // The map knows the terrain under the focus; the viewer stands that much higher, so
        // a height is a height above the ground. The ground eases to a newly loaded DEM
        // rather than jumping to it.
        let focus = placement.anchor
        let elevation = Double(maplibre_visionos_terrain_elevation(map, focus.latitude, focus.longitude))
        if elevation.isFinite, (-500...9000).contains(elevation) {
            // The ground under the focus rises the moment a finer elevation says so, since a
            // viewer below the drawn terrain sees its underside; it sinks gently.
            if elevation > placement.focusElevation {
                placement.focusElevation = elevation
            } else {
                placement.focusElevation += (elevation - placement.focusElevation) * 0.1
            }
        }
        stats.add(
            total: CACurrentMediaTime() - frameStart, render: renderSeconds, copy: copySeconds,
            gpuAllocated: device.currentAllocatedSize, availableMB: lastAvailableMemory >> 20)
        trace.flush(map, frame: traceFrame) { FrameStats.memoryMB().footprint }
    }

    private func present(_ drawable: LayerRenderer.Drawable, on commandBuffer: MTLCommandBuffer, frame: LayerRenderer.Frame,
                         replayFrame: FlightReplay.Frame? = nil, head: simd_float4x4 = matrix_identity_float4x4,
                         terrainValid: Bool = false) {
        eyeTargets.copy(to: drawable, commandBuffer: commandBuffer, opaque: placement.immersion == .full)
        if let replayFrame, replayFrame.enabled {
            drawFlightOverlay(replayFrame, head: head, drawable: drawable, command: commandBuffer, terrainValid: terrainValid)
        }
        drawable.encodePresent(commandBuffer: commandBuffer)
        commandBuffer.commit()
        frame.endSubmission()
    }

    private func drawFlightOverlay(_ frame: FlightReplay.Frame, head: simd_float4x4,
                                   drawable: LayerRenderer.Drawable, command: MTLCommandBuffer, terrainValid: Bool) {
        guard frame.view == .fpv || frame.returnSeconds != nil else { return }
        let telemetry = FlightTelemetry.resolve(frame)
        let symbolsVisible = terrainValid && !flightCamera.isBoarding && frame.view == .fpv && frame.observation != nil
        if symbolsVisible { flightSymbols?.prepare(telemetry: telemetry) }
        flightHUD?.prepare(frame: frame, head: head, placement: placement, terrainValid: terrainValid,
                           boarding: flightCamera.isBoarding, telemetry: telemetry)
        // One overlay pass per eye avoids storing and loading the full drawable between symbols and text.
        for index in drawable.views.indices {
            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = drawable.colorTextures[index]
            pass.colorAttachments[0].loadAction = .load
            pass.colorAttachments[0].storeAction = .store
            guard let encoder = command.makeRenderCommandEncoder(descriptor: pass) else { continue }
            encoder.label = "Flight overlay eye \(index)"
            if symbolsVisible { flightSymbols?.encode(placement: placement, head: head, drawable: drawable, index: index, encoder: encoder) }
            flightHUD?.encode(head: head, drawable: drawable, index: index, encoder: encoder)
            encoder.endEncoding()
        }
    }

    private static func seconds(_ duration: Duration) -> TimeInterval {
        let parts = duration.components
        return TimeInterval(parts.seconds) + TimeInterval(parts.attoseconds) / 1e18
    }
}
