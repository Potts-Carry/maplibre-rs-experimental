//! A host that draws its maps in slots, on demand, stops drawing those that show their final
//! image.
#![allow(clippy::expect_used, clippy::panic)]

mod hidden_views;

use std::time::Duration;

use super::{
    streaming_tests::{eastbound_eye, flying_map, LateTiles},
    *,
};
use crate::{
    coords::{LatLon, Zoom},
    render::frame_signals::RedrawReasons,
    window::PhysicalSize,
};

const HERE: LatLon = LatLon {
    latitude: 41.66,
    longitude: -1.0,
};
const THERE: LatLon = LatLon {
    latitude: 43.0,
    longitude: 2.0,
};

fn chart(center: LatLon) -> SlotView {
    SlotView::Camera {
        center,
        zoom: Zoom::new(11.0),
        bearing_deg: 0.0,
        pitch_deg: 0.0,
    }
}

struct Host {
    map: HeadlessMap,
    slots: Vec<ViewSlotId>,
    tiles: LateTiles,
    frame: u64,
}

impl Host {
    async fn with_slots(count: usize) -> Self {
        let tiles = LateTiles::default();
        let (map, first) = flying_map(&tiles, None).await;
        Self::new(map, first, tiles, count)
    }

    fn new(mut map: HeadlessMap, first: ViewSlotId, tiles: LateTiles, count: usize) -> Self {
        let mut slots = vec![first];
        slots.resize_with(count, || {
            map.register_view_slot(ViewSlotConfig {
                size: PhysicalSize::new(400, 300).expect("size"),
                depth_readout: false,
            })
        });
        Self {
            map,
            slots,
            tiles,
            frame: 0,
        }
    }

    async fn draw(&mut self, views: &[SlotView]) {
        self.map
            .run_multi_view_frame(MultiViewFrame {
                timestamp: Duration::from_millis(self.frame * 25),
                opaque_environment: true,
                request_overscan: 1.0,
                slots: self
                    .slots
                    .iter()
                    .zip(views)
                    .map(|(slot, view)| ViewSlotEntry {
                        slot: *slot,
                        view: *view,
                        policy: CoveringPolicy::Independent,
                    })
                    .collect(),
            })
            .expect("frame");
        self.frame += 1;
        self.tiles.advance();
        for _ in 0..16 {
            crate::headless::map::test_async::yield_once().await;
        }
    }

    /// Draws `views` until the map asks for no further frame.
    async fn rest(&mut self, views: &[SlotView]) {
        // More than the frames any of these views takes to load and show its tiles.
        for _ in 0..2_000 {
            self.draw(views).await;
            if !self.map.needs_redraw() {
                assert!(!self.map.has_ready_work());
                return;
            }
        }
        panic!("the views never rest: {:?}", self.map.redraw_reasons());
    }

    /// Draws `views` for a while longer: a map that rested has nothing left to draw.
    async fn is_finished(&mut self, views: &[SlotView]) {
        for later in 0..20 {
            self.draw(views).await;
            assert_eq!(
                self.map.last_frame_stats().drape_redraws,
                0,
                "a drape drawn {later} frames after the map asked for no more"
            );
            for slot in &self.slots {
                assert_eq!(self.map.view_slot_pending_drapes(*slot).expect("slot"), 0);
            }
        }
    }

    fn camera_revision(&self) -> u64 {
        self.map.context().camera_revision()
    }
}

#[test]
fn a_still_chart_in_a_slot_rests_until_something_moves() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let mut host = Host::with_slots(1).await;
        host.rest(&[chart(HERE)]).await;

        // The camera the next frame's is compared with is still the slot's.
        let still = host.camera_revision();
        host.draw(&[chart(HERE)]).await;
        assert_eq!(host.camera_revision(), still);
        assert!(!host.map.needs_redraw());

        host.draw(&[chart(THERE)]).await;
        assert_ne!(host.camera_revision(), still);
        assert!(
            host.map.needs_redraw(),
            "the tiles of the new place are still to come"
        );
        host.rest(&[chart(THERE)]).await;

        host.map.map_context.view_state.update_zoom(Zoom::new(3.0));
        assert_eq!(
            host.map.redraw_reasons(),
            RedrawReasons {
                camera_moved: true,
                ..RedrawReasons::default()
            },
            "the map's own view moved"
        );
        assert!(host.map.has_ready_work());
        host.rest(&[chart(THERE)]).await;
    })
}

#[test]
fn still_views_of_different_ground_rest_together() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let mut host = Host::with_slots(3).await;
        let ahead = SlotView::External(eastbound_eye(HERE, 2_049.0));
        host.rest(&[ahead, chart(HERE), chart(THERE)]).await;
    })
}

/// The ground of a place seen before needs no tile, so nothing but the map's own word brings
/// the frames that finish its drapes.
#[test]
fn a_view_rests_only_once_its_image_is_final() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let ahead = |at| SlotView::External(eastbound_eye(at, 2_049.0));
        for views in [
            [chart(HERE), chart(THERE)],
            [ahead(HERE), ahead(THERE)],
            [ahead(HERE), chart(HERE)],
        ] {
            let mut host = Host::with_slots(1).await;
            for view in [views[0], views[1], views[0], views[1]] {
                host.rest(&[view]).await;
                host.is_finished(&[view]).await;
            }
            let mut host = Host::with_slots(2).await;
            for pair in [views, [views[1], views[0]], views] {
                host.rest(&pair).await;
                host.is_finished(&pair).await;
            }
        }
    })
}
