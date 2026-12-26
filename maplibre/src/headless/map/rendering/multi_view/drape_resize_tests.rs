//! Ground keeps its imagery while the drapes of a view that stands still change their
//! resolution, however many frames that takes.
#![allow(clippy::expect_used, clippy::panic)]

use std::time::Duration;

use cgmath::{Deg, Matrix3, Matrix4};

use super::{
    streaming_tests::{eastbound_eye, flying_map, LateTiles},
    *,
};
use crate::{
    coords::{LatLon, WorldTileCoords},
    render::{
        eventually::Eventually::{self, Initialized},
        settings::TerrainDrapeMode,
    },
    terrain::{queue_system::TerrainEyeFrame, resources::TerrainResources},
    window::PhysicalSize,
};

/// Drapes an external view may draw in one frame of [`flying_map`].
const DRAPES_PER_FRAME: u32 = 3;

/// A stereo pair looking to its horizon and a sensor looking down, all standing still.
struct Rig {
    map: HeadlessMap,
    tiles: LateTiles,
    eyes: [ViewSlotId; 2],
    sensor: ViewSlotId,
    frame: u64,
}

/// Each terrain tile drawn, with the part of the drape it shows and whether it shows none.
type Ground = Vec<(WorldTileCoords, [[f32; 4]; 4], bool)>;

impl Rig {
    async fn new() -> Self {
        let tiles = LateTiles::with_detailed_imagery();
        let (mut map, left) = flying_map(&tiles, None).await;
        let config = ViewSlotConfig {
            size: PhysicalSize::new(320, 240).expect("size"),
            depth_readout: false,
        };
        let right = map.register_view_slot(ViewSlotConfig {
            size: PhysicalSize::new(800, 450).expect("size"),
            depth_readout: false,
        });
        let sensor = map.register_view_slot(config);
        Self {
            map,
            tiles,
            eyes: [left, right],
            sensor,
            frame: 0,
        }
    }

    fn resize(&mut self, edge_px: u32) {
        self.map
            .set_terrain_drape_mode(TerrainDrapeMode::Draped { edge_px });
    }

    /// Draws the pair, or the sensor, and returns the ground of the last view drawn.
    fn draw(&mut self, sensor: bool) -> Ground {
        let eye = eastbound_eye(LatLon::new(41.66, -1.0), 2_049.0);
        let entry = |slot, view, policy| ViewSlotEntry {
            slot,
            view: SlotView::External(view),
            policy,
        };
        let slots = if sensor {
            let mut down = eye;
            down.view = Matrix4::from(Matrix3::from_angle_x(Deg(60.0))) * down.view;
            vec![entry(self.sensor, down, CoveringPolicy::Independent)]
        } else {
            let [left, right] = self.eyes;
            vec![
                entry(left, eye, CoveringPolicy::Independent),
                entry(right, eye, CoveringPolicy::StereoReuse(left)),
            ]
        };
        self.map
            .run_multi_view_frame(MultiViewFrame {
                timestamp: Duration::from_millis(self.frame * 25),
                opaque_environment: true,
                request_overscan: 1.0,
                slots,
            })
            .expect("frame");
        self.frame += 1;
        let frame = self.map.world().resources.get::<TerrainEyeFrame>();
        let mut ground: Ground = frame
            .expect("terrain")
            .0
            .iter()
            .map(|(coords, tile)| (*coords, tile.drape_matrix, tile.fog_opacity[2] > 0.5))
            .collect();
        ground.sort_by_key(|(coords, ..)| (u8::from(coords.z), coords.x, coords.y));
        ground
    }

    fn pending(&self, sensor: bool) -> usize {
        let slot = if sensor { self.sensor } else { self.eyes[0] };
        self.map.view_slot_pending_drapes(slot).expect("slot")
    }

    /// Draws every view until none waits for a tile or a drape.
    async fn load(&mut self) -> [Ground; 2] {
        for _ in 0..2_000 {
            let ground = [self.draw(false), self.draw(true)];
            self.tiles.advance();
            for _ in 0..16 {
                crate::headless::map::test_async::yield_once().await;
            }
            let loading = crate::io::tile_backpressure::tiles_in_flight(self.map.world()) > 0;
            if !loading && self.pending(false) + self.pending(true) == 0 {
                return ground;
            }
        }
        panic!("the views never settled");
    }

    /// Draws one view until its drapes have their new size. No frame may show another part of
    /// a drape than the settled view did, nor draw more drapes than its budget.
    fn settle(&mut self, sensor: bool, settled: &Ground) -> usize {
        let mut waited = Vec::new();
        for _ in 0..500 {
            let ground = self.draw(sensor);
            assert_eq!(&ground, settled, "the ground keeps its own imagery");
            let redraws = self.map.last_frame_stats().drape_redraws;
            assert!(redraws <= DRAPES_PER_FRAME, "{redraws} drapes in one frame");
            waited.push(self.pending(sensor));
            if waited.last() == Some(&0) {
                assert!(waited.is_sorted_by(|a, b| a > b), "{waited:?} counts down");
                let _ = self.draw(sensor);
                assert_eq!(self.map.last_frame_stats().drape_redraws, 0);
                return waited.len();
            }
        }
        panic!("the resize never settled: {waited:?}");
    }

    fn terrain(&self) -> &TerrainResources {
        match self
            .map
            .world()
            .resources
            .get::<Eventually<TerrainResources>>()
        {
            Some(Initialized(terrain)) => terrain,
            _ => panic!("no terrain"),
        }
    }
}

#[test]
fn a_new_drape_size_uncovers_no_ground_in_any_view() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let mut rig = Rig::new().await;
        let [horizon, below] = rig.load().await;
        assert!(horizon.len() > 8, "{} tiles in view", horizon.len());
        assert!(horizon.iter().chain(&below).all(|(.., bare)| !bare));
        let (before, _) = rig.terrain().texture_bytes();

        rig.resize(256);
        let frames = rig.settle(false, &horizon);
        assert!(frames > 2, "the resize took {frames} frames");
        // The sensor drew nothing meanwhile and finds its own drapes as it left them.
        rig.settle(true, &below);

        let terrain = rig.terrain();
        let (held, spare) = terrain.drape_counts();
        let largest = (held + spare) * 256 * 256 * 4 * 4 / 3;
        let (after, _) = terrain.texture_bytes();
        assert!(
            after <= largest && after < before,
            "{after} of {before} bytes held"
        );
        assert!(terrain.scratch_for_size(1024).is_none());

        rig.resize(1024);
        rig.settle(false, &horizon);
        rig.settle(true, &below);
        assert!(rig.terrain().scratch_for_size(1024).is_some());
    })
}
