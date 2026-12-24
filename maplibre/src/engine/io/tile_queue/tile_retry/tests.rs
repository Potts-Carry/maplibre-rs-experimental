use std::collections::HashSet;

use super::*;

mod sources;

/// The sources that the request which is due is limited to; `None` for every source.
fn asked(world: &World, coords: WorldTileCoords, kind: RequestKind) -> Option<Vec<String>> {
    match ask(world, coords, kind, false, || None) {
        Ask::Every => None,
        Ask::Only(sources) => Some(sources),
        Ask::Nothing => Some(Vec::new()),
    }
}

#[test]
fn only_requests_out_of_use_that_nobody_wanted_are_given_up() {
    let mut world = World::default();
    let (kept, dropped) = (
        WorldTileCoords::from((1, 1, 2_u8.into())),
        WorldTileCoords::from((3, 3, 2_u8.into())),
    );
    started(&mut world, kept, RequestKind::Vector, 1, None);
    started(&mut world, dropped, RequestKind::Vector, 2, None);
    want(&mut world, RequestKind::Vector, &HashSet::new());
    let in_use = HashSet::from([kept]);
    assert_eq!(cancel_unwanted(&mut world, &in_use), [dropped]);
    assert!(
        waiting(&world, kept, RequestKind::Vector),
        "a tile in use keeps its request"
    );
    assert!(!waiting(&world, dropped, RequestKind::Vector));
    // A family that did not run this frame leaves its requests alone.
    started(&mut world, dropped, RequestKind::Raster, 3, None);
    assert!(cancel_unwanted(&mut world, &HashSet::new()).is_empty());
}

#[test]
fn a_refresh_for_some_sources_is_taken_once_and_a_refresh_for_every_source_outranks_it() {
    let mut world = World::default();
    let coords = WorldTileCoords::from((1, 1, 2_u8.into()));
    started(&mut world, coords, RequestKind::Vector, 1, None);
    completed(
        &mut world,
        TileRequestOutcome {
            coords,
            kind: RequestKind::Vector,
            attempt: Some(1),
            disposition: RequestDisposition::Complete,
        },
    );
    refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &["a".into()]);
    refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &["b".into()]);
    assert!(due(&mut world, coords, RequestKind::Vector));
    assert_eq!(
        asked(&world, coords, RequestKind::Vector),
        Some(vec!["a".into(), "b".into()]),
        "refreshes for some sources add up"
    );
    started(
        &mut world,
        coords,
        RequestKind::Vector,
        2,
        Some(&["a".into(), "b".into()]),
    );
    completed(
        &mut world,
        TileRequestOutcome {
            coords,
            kind: RequestKind::Vector,
            attempt: Some(2),
            disposition: RequestDisposition::Complete,
        },
    );
    assert!(!due(&mut world, coords, RequestKind::Vector));
    refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &["a".into()]);
    assert_eq!(
        asked(&world, coords, RequestKind::Vector),
        Some(vec!["a".into()]),
        "the request that was made for them leaves none behind"
    );
    refresh_tiles(&mut world, RequestKind::Vector, &[coords]);
    refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &["b".into()]);
    assert_eq!(
        asked(&world, coords, RequestKind::Vector),
        None,
        "a refresh for every source outranks the ones for some, before or after it"
    );
}

#[test]
fn a_retried_attempt_is_for_what_it_was_issued_for_whatever_changed_meanwhile() {
    let outcome = |attempt| TileRequestOutcome {
        coords: WorldTileCoords::default(),
        kind: RequestKind::Vector,
        attempt: Some(attempt),
        disposition: RequestDisposition::Retry,
    };
    let coords = WorldTileCoords::default();
    let mut world = World::default();
    pass(&mut world, Duration::from_secs(7));
    started(&mut world, coords, RequestKind::Vector, 1, None);
    refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &["a".into()]);
    completed(&mut world, outcome(1));
    pass(&mut world, Duration::from_secs(1));
    assert!(due(&mut world, coords, RequestKind::Vector));
    assert_eq!(
        asked(&world, coords, RequestKind::Vector),
        None,
        "an attempt for every source is retried for every source"
    );
    started(
        &mut world,
        coords,
        RequestKind::Vector,
        2,
        Some(&["a".into()]),
    );
    refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &["b".into()]);
    completed(&mut world, outcome(2));
    pass(&mut world, Duration::from_secs(2));
    assert!(due(&mut world, coords, RequestKind::Vector));
    assert_eq!(
        asked(&world, coords, RequestKind::Vector),
        Some(vec!["a".into(), "b".into()]),
        "an attempt for some sources is retried for them and what changed since"
    );
}

#[test]
fn cancelled_kept_resident_tile_stays_quiet_offscreen_and_is_due_on_reentry() {
    let mut world = World::default();
    let coords = WorldTileCoords::from((2, 3, 4_u8.into()));
    started(&mut world, coords, RequestKind::Vector, 1, None);
    completed(
        &mut world,
        TileRequestOutcome {
            coords,
            kind: RequestKind::Vector,
            attempt: Some(1),
            disposition: RequestDisposition::Complete,
        },
    );
    // Start a partial/full refresh while in view, then pan away and cancel it.
    started(
        &mut world,
        coords,
        RequestKind::Vector,
        2,
        Some(&["aero_nav_points".into()]),
    );
    want(&mut world, RequestKind::Vector, &HashSet::new());
    let cancelled = cancel_unwanted_with_kinds(&mut world, &HashSet::new());
    assert_eq!(cancelled, vec![(coords, RequestKind::Vector)]);

    reschedule_cancelled_kept(&mut world, coords, RequestKind::Vector);

    assert!(
        !needs_frame(&world),
        "kept tile rescheduled out of view must not wake idle frames"
    );
    assert!(
        !accepts(&world, coords, RequestKind::Vector, Some(2)),
        "late replies from cancelled attempt must be rejected"
    );
    assert!(
        due(&mut world, coords, RequestKind::Vector),
        "kept tile must immediately be due for refresh on re-entry"
    );
    assert_eq!(
        asked(&world, coords, RequestKind::Vector),
        None,
        "full-tile refresh must supersede any partial source scope"
    );
    // Future GeoJSON mutations before re-entry still mark this tile due.
    refresh_tiles(&mut world, RequestKind::Vector, &[coords]);
    assert!(due(&mut world, coords, RequestKind::Vector));
}

/// Asks for the tile and lets the request end; returns the time until it is asked for again.
fn pause_after(world: &mut World, disposition: RequestDisposition) -> Option<Duration> {
    let (coords, kind) = (WorldTileCoords::default(), RequestKind::Raster);
    let attempt = next_attempt(world);
    started(world, coords, kind, attempt, None);
    completed(
        world,
        TileRequestOutcome {
            coords,
            kind,
            attempt: Some(attempt),
            disposition,
        },
    );
    next_retry_delay(world)
}

/// Moves the clock that the host hands in.
fn pass(world: &mut World, time: Duration) {
    world
        .resources
        .get_or_init_mut::<crate::tcs::frame_input::FrameInput>()
        .timestamp += time;
}

/// The pauses in seconds after each of so many refusals in a row, each waited out.
fn pauses_after_refusals(world: &mut World, refusals: usize) -> Vec<u64> {
    (0..refusals)
        .map(|_| {
            let pause = pause_after(world, RequestDisposition::Failed).expect("a time to ask");
            pass(world, pause);
            assert!(due(world, WorldTileCoords::default(), RequestKind::Raster));
            pause.as_secs()
        })
        .collect()
}

#[test]
fn a_tile_that_is_refused_again_and_again_is_asked_for_less_and_less() {
    let mut world = World::default();
    pass(&mut world, Duration::from_secs(7));
    assert_eq!(
        pauses_after_refusals(&mut world, 6),
        [30, 60, 120, 240, 300, 300]
    );
    assert_eq!(
        pause_after(&mut world, RequestDisposition::Complete),
        None,
        "a tile that came is done"
    );
    assert_eq!(
        pauses_after_refusals(&mut world, 2),
        [30, 60],
        "a tile that came is refused for the first time again"
    );
}

#[test]
fn only_what_can_mend_a_refusal_shortens_its_pause() {
    let mut world = World::default();
    pass(&mut world, Duration::from_secs(7));
    assert_eq!(pauses_after_refusals(&mut world, 2), [30, 60]);
    for seconds in [1, 2] {
        assert_eq!(
            pause_after(&mut world, RequestDisposition::Retry),
            Some(Duration::from_secs(seconds)),
            "a temporary failure has its own pause"
        );
    }
    assert_eq!(
        pauses_after_refusals(&mut world, 1),
        [120],
        "a temporary failure in between mends nothing"
    );

    let refreshed = [WorldTileCoords::default()];
    refresh_tiles(&mut world, RequestKind::Raster, &refreshed);
    assert_eq!(next_retry_delay(&world), Some(Duration::ZERO));
    assert_eq!(
        pauses_after_refusals(&mut world, 2),
        [30, 60],
        "the data changed while the tile waited"
    );

    let attempt = next_attempt(&mut world);
    let [coords] = refreshed;
    started(&mut world, coords, RequestKind::Raster, attempt, None);
    refresh_tiles(&mut world, RequestKind::Raster, &refreshed);
    completed(
        &mut world,
        TileRequestOutcome {
            coords,
            kind: RequestKind::Raster,
            attempt: Some(attempt),
            disposition: RequestDisposition::Failed,
        },
    );
    assert_eq!(next_retry_delay(&world), Some(Duration::ZERO));
    assert_eq!(
        pauses_after_refusals(&mut world, 1),
        [30],
        "the data changed while the request was under way"
    );
}

/// Ends a request for the tile, limited to `only` if given, and starts none.
fn request(
    world: &mut World,
    kind: RequestKind,
    only: Option<&[String]>,
    disposition: RequestDisposition,
) {
    let coords = WorldTileCoords::default();
    let attempt = next_attempt(world);
    started(world, coords, kind, attempt, only);
    completed(
        world,
        TileRequestOutcome {
            coords,
            kind,
            attempt: Some(attempt),
            disposition,
        },
    );
}

#[test]
fn new_data_of_one_source_leaves_the_pause_of_what_was_refused_alone() {
    let (coords, kind) = (WorldTileCoords::default(), RequestKind::Vector);
    let live = ["live".to_owned()];
    let mut world = World::default();
    pass(&mut world, Duration::from_secs(7));
    request(&mut world, kind, None, RequestDisposition::Failed);
    for left in [20, 10] {
        pass(&mut world, Duration::from_secs(10));
        refresh_tiles_for_sources(&mut world, kind, &[coords], &live);
        assert!(due(&mut world, coords, kind));
        assert_eq!(
            asked(&world, coords, kind),
            Some(live.to_vec()),
            "the new data alone is asked for"
        );
        request(&mut world, kind, Some(&live), RequestDisposition::Complete);
        assert!(!due(&mut world, coords, kind));
        assert_eq!(next_retry_delay(&world), Some(Duration::from_secs(left)));
        assert!(!awaits_retry(&world), "nothing waits for what was refused");
    }
    pass(&mut world, Duration::from_secs(10));
    refresh_tiles_for_sources(&mut world, kind, &[coords], &live);
    assert!(due(&mut world, coords, kind));
    assert_eq!(
        asked(&world, coords, kind),
        None,
        "once the pause has run out, new data does not narrow the request"
    );
    request(&mut world, kind, None, RequestDisposition::Failed);
    assert_eq!(
        next_retry_delay(&world),
        Some(Duration::from_secs(60)),
        "the new data in between mended nothing"
    );
}

#[test]
fn new_data_of_the_source_that_was_refused_ends_its_pause() {
    let (coords, kind) = (WorldTileCoords::default(), RequestKind::Raster);
    let live = ["live".to_owned()];
    let mut world = World::default();
    pass(&mut world, Duration::from_secs(7));
    request(&mut world, kind, None, RequestDisposition::Complete);
    request(&mut world, kind, Some(&live), RequestDisposition::Failed);
    assert_eq!(next_retry_delay(&world), Some(FAILED_PAUSE));
    refresh_tiles_for_sources(&mut world, kind, &[coords], &live);
    assert!(due(&mut world, coords, kind));
    request(&mut world, kind, Some(&live), RequestDisposition::Complete);
    assert_eq!(next_retry_delay(&world), None, "the new data came");
}

#[test]
fn a_change_of_the_whole_tile_mends_a_refusal_while_other_data_is_under_way() {
    let (coords, kind) = (WorldTileCoords::default(), RequestKind::Raster);
    let live = ["live".to_owned()];
    for ending in [RequestDisposition::Complete, RequestDisposition::Retry] {
        let mut world = World::default();
        pass(&mut world, Duration::from_secs(7));
        assert_eq!(pauses_after_refusals(&mut world, 1), [30]);
        request(&mut world, kind, None, RequestDisposition::Failed);
        let attempt = next_attempt(&mut world);
        started(&mut world, coords, kind, attempt, Some(&live));
        refresh_tiles(&mut world, kind, &[coords]);
        completed(
            &mut world,
            TileRequestOutcome {
                coords,
                kind,
                attempt: Some(attempt),
                disposition: ending,
            },
        );
        pass(&mut world, Duration::from_secs(1));
        assert!(due(&mut world, coords, kind));
        assert_eq!(
            pauses_after_refusals(&mut world, 1),
            [30],
            "the live data's request ended with {ending:?}"
        );
    }
}

#[test]
fn a_failure_of_one_request_family_does_not_widen_the_requests_of_another() {
    let coords = WorldTileCoords::default();
    let live = ["live".to_owned()];
    for disposition in [RequestDisposition::Failed, RequestDisposition::Retry] {
        for other in [RequestKind::Raster, RequestKind::Dem] {
            let mut world = World::default();
            pass(&mut world, Duration::from_secs(7));
            request(
                &mut world,
                RequestKind::Vector,
                None,
                RequestDisposition::Complete,
            );
            request(&mut world, other, None, disposition);
            pass(&mut world, FAILED_PAUSE);
            assert!(due(&mut world, coords, other));
            refresh_tiles_for_sources(&mut world, RequestKind::Vector, &[coords], &live);
            assert_eq!(
                asked(&world, coords, RequestKind::Vector),
                Some(live.to_vec()),
                "{other:?} ended with {disposition:?}"
            );
        }
    }
}
