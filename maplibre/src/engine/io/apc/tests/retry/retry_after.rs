//! A server that asks to be left alone gets the pause it asks for.
use std::time::Duration;

use super::{
    fixture::{Fixture, Kind},
    source::Response,
};
use crate::{
    coords::{WorldCoords, Zoom},
    render::view_state::ViewState,
    window::PhysicalSize,
};

const ASKED: Duration = Duration::from_secs(120);

/// The frames, in milliseconds, up to the end of the pause, and whether a request goes out.
const FRAMES: [(u64, bool); 5] = [
    (0, true),
    (1000, false),
    (30_000, false),
    (119_999, false),
    (120_000, true),
];

#[tokio::test]
async fn a_server_is_left_alone_for_as_long_as_it_asks() {
    for kind in [Kind::Raster, Kind::Dem, Kind::Vector] {
        let mut test = Fixture::new(kind, false).await;
        test.source.set(Response::RetryAfter(503, ASKED.as_secs()));
        let mut requests = 0;
        for (time, asked) in FRAMES {
            test.frame(time);
            test.receive().await;
            requests += usize::from(asked);
            assert_eq!(test.source.requests(), requests, "at {time} ms");
            assert!(
                !test.context.has_scheduled_retries(),
                "nothing waits so long for a tile"
            );
            test.source.set(match kind {
                Kind::Vector => Response::Bytes(super::vector::tile()),
                Kind::Raster | Kind::Dem => Response::Image,
            });
        }
        assert!(test.loaded());
        assert_eq!(test.context.next_retry_delay(), None);
    }
}

#[tokio::test]
async fn a_server_is_left_alone_for_tiles_that_are_cut_from_its_last_zoom() {
    use crate::style::source::Source;
    let mut test = Fixture::new(Kind::Vector, true).await;
    if let Some(Source::Vector(healthy)) = test.context.style.sources.get_mut("healthy") {
        healthy.maxzoom = Some(1);
    }
    test.source
        .set_healthy(Response::Bytes(super::vector::tile()));
    test.source.set(Response::RetryAfter(429, ASKED.as_secs()));
    // Inside one tile of zoom 1, which is cut from the other source's tile of zoom 0.
    test.context.view_state = ViewState::new(
        PhysicalSize::new(16, 16).expect("size"),
        WorldCoords::from((384.0, 384.0)),
        Zoom::new(1.0),
        cgmath::Deg(0.0),
        cgmath::Rad(0.64),
    );
    let mut before = 0;
    for (time, asked) in FRAMES {
        test.frame(time);
        test.receive().await;
        let requests = test.source.requests_for("/unstable/");
        assert_eq!(requests > before, asked, "at {time} ms: {requests}");
        before = requests;
    }
}
