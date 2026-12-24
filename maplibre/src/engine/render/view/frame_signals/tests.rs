use std::time::Duration;

use super::*;
use crate::{
    coords::WorldTileCoords,
    io::tile_retry::{self, RequestDisposition, RequestKind, TileRequestOutcome},
};

fn outcome(coords: WorldTileCoords, disposition: RequestDisposition) -> TileRequestOutcome {
    TileRequestOutcome {
        coords,
        kind: RequestKind::Raster,
        attempt: Some(7),
        disposition,
    }
}

#[test]
fn a_finished_request_tells_the_host_and_dirties_the_map() {
    let mut world = World::default();
    let coords = WorldTileCoords::default();
    tile_retry::started(&mut world, coords, RequestKind::Raster, 7, None);
    assert!(
        tile_retry::needs_frame(&world),
        "a request in flight needs a frame"
    );

    tile_retry::completed(&mut world, outcome(coords, RequestDisposition::Complete));

    let signals = world.resources.get::<FrameSignals>().expect("signals");
    assert!(signals.dirty);
    assert_eq!(
        signals.events,
        [ResourceReady::Tile {
            coords,
            kind: RequestKind::Raster,
            loaded: true
        }]
    );
    assert!(
        !tile_retry::needs_frame(&world),
        "nothing is in flight any more"
    );
}

#[test]
fn a_failed_request_is_reported_as_not_loaded() {
    let mut world = World::default();
    let coords = WorldTileCoords::default();
    tile_retry::started(&mut world, coords, RequestKind::Raster, 7, None);
    tile_retry::completed(&mut world, outcome(coords, RequestDisposition::Retry));
    let signals = world.resources.get::<FrameSignals>().expect("signals");
    assert!(matches!(
        signals.events.as_slice(),
        [ResourceReady::Tile { loaded: false, .. }]
    ));
}

#[test]
fn gpu_time_is_filed_under_the_frame_it_measured() {
    use crate::render::frame_trace::{Clock, FrameTrace, FrameTraceSlot};
    let mut world = World::default();
    world
        .resources
        .insert(FrameTraceSlot(Some(FrameTrace::new(8))));
    crate::render::frame_trace::record_gpu_time(&mut world, 4, Duration::from_millis(3));
    let export = world
        .resources
        .get_mut::<FrameTraceSlot>()
        .and_then(|slot| slot.0.as_mut())
        .expect("trace")
        .export();
    assert_eq!(export.frames.len(), 1);
    assert_eq!(export.frames[0].frame, 4);
    assert_eq!(export.frames[0].spans[0].clock, Clock::Gpu);
}

/// Each eye of a host frame closes its own pass, and only the first one uploads.
#[test]
fn uploads_put_off_are_told_after_the_last_eye_and_until_a_frame_puts_none_off() {
    use crate::{
        coords::{LatLon, WorldCoords, Zoom},
        render::{frame_trace::record_finished_frame, view_state::ViewState},
        window::PhysicalSize,
    };
    let zoom = Zoom::new(3.0);
    let view = ViewState::new(
        PhysicalSize::new(800, 600).expect("viewport"),
        WorldCoords::from_lat_lon(LatLon::new(0.0, 0.0), zoom),
        zoom,
        cgmath::Deg(0.0),
        cgmath::Deg(36.87),
    );
    let mut world = World::default();
    let finish = |world: &mut World, frame: u64, index: usize| {
        world.resources.insert(EyeInFrame { index, frame });
        record_finished_frame(world, &view, 0, Vec::new(), 0);
        world
            .resources
            .get::<FrameSignals>()
            .is_some_and(|signals| signals.uploads_deferred)
    };
    defer_uploads(&mut world);
    assert!(finish(&mut world, 1, 0));
    assert!(finish(&mut world, 1, 1));
    assert!(!finish(&mut world, 2, 0));
    assert!(!finish(&mut world, 2, 1));
}
