use super::super::super::{
    fixture::{Fixture, Kind},
    source::Response,
};

#[tokio::test]
async fn vector_transport_timeout_rate_limit_and_server_failures_retry() {
    for response in [
        Response::Disconnect,
        Response::Status(408),
        Response::Status(429),
        Response::Status(500),
        Response::Status(502),
    ] {
        let mut test = Fixture::new(Kind::Vector, false).await;
        test.source.set(response);
        test.frame(0);
        test.receive().await;
        assert!(!test.loaded());
        test.source.set(Response::Bytes(super::super::tile()));
        test.frame(1000);
        test.receive().await;
        assert!(
            test.loaded(),
            "temporary failure recovers in the same component"
        );
    }
}

#[tokio::test]
async fn a_vector_tile_that_does_not_exist_is_asked_for_once() {
    let mut test = Fixture::new(Kind::Vector, false).await;
    test.source.set(Response::Status(404));
    test.frame(0);
    test.receive().await;
    assert!(!test.loaded());
    test.source.set(Response::Bytes(super::super::tile()));
    for time in [1000, 30000, 60000] {
        test.frame(time);
        test.receive().await;
    }
    assert_eq!(test.source.requests(), 1);
}

#[tokio::test]
async fn vector_client_and_decode_failures_are_asked_for_again_after_a_pause() {
    for response in [
        Response::Status(403),
        Response::Status(400),
        Response::Corrupt,
    ] {
        let mut test = Fixture::new(Kind::Vector, false).await;
        test.source.set(response);
        test.frame(0);
        test.receive().await;
        assert!(!test.loaded());
        test.source.set(Response::Bytes(super::super::tile()));
        for time in [1, 1000, 29999] {
            test.frame(time);
            test.receive().await;
            assert_eq!(test.source.requests(), 1, "not before the pause ends");
        }
        test.frame(30000);
        test.receive().await;
        assert_eq!(test.source.requests(), 2);
        assert!(test.loaded(), "a source that recovers reaches the map");
        test.frame(60000);
        test.receive().await;
        assert_eq!(test.source.requests(), 2, "a tile that came is done");
    }
}

#[tokio::test]
async fn healthy_vector_source_does_not_reset_the_failed_source_backoff() {
    let mut test = Fixture::new(Kind::Vector, true).await;
    test.source
        .set_healthy(Response::Bytes(super::super::tile()));
    let mut time = 0;
    // The first request asks both sources, and each retry the one that failed.
    let mut requests = 1;
    for delay in [1000, 2000, 4000, 8000, 16000, 30000, 30000] {
        test.frame(time);
        test.receive().await;
        requests += 1;
        assert_eq!(test.source.requests(), requests);
        assert_eq!(test.source.requests_for("/healthy/"), 1);
        assert!(
            !test.loaded(),
            "incomplete source coverage retains fallback"
        );
        for offset in [0, 1, delay - 1] {
            test.frame(time + offset);
            test.receive().await;
            assert_eq!(
                test.source.requests(),
                requests,
                "partial success cannot cause a request storm"
            );
        }
        time += delay;
    }
    test.source.set(Response::Bytes(super::super::tile()));
    test.frame(time);
    test.receive().await;
    assert!(test.loaded());
    test.frame(time + 60000);
    test.receive().await;
    assert_eq!(
        test.source.requests(),
        requests + 1,
        "complete success cancels retries"
    );
}

#[tokio::test]
async fn a_source_without_the_tile_leaves_its_layers_empty_and_the_others_drawn() {
    let mut test = Fixture::new(Kind::Vector, true).await;
    let mut frames = super::super::render::Frames::new(&mut test);
    test.source
        .set_healthy(Response::Bytes(super::super::tile()));
    test.source.set(Response::Status(404));
    test.frame(0);
    test.receive().await;
    assert_eq!(test.source.requests(), 2);
    assert!(
        test.loaded(),
        "the tile is complete with the layers of the source that has it"
    );
    super::super::render::assert_center(
        &frames.render(&mut test),
        [255, 0, 0, 255],
        "the healthy source's fill is drawn where the other source has no tile",
    );
    for time in [1000, 30000, 60000] {
        test.frame(time);
        test.receive().await;
    }
    assert_eq!(
        test.source.requests(),
        2,
        "a source without the tile is not asked for it again"
    );
}
