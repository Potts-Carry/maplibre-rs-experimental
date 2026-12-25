//! Each source of a tile waits for itself, over requests that name the sources that failed.

use super::*;

const KIND: RequestKind = RequestKind::Vector;

fn tile() -> WorldTileCoords {
    WorldTileCoords::default()
}

fn failure(source: &str, disposition: RequestDisposition) -> SourceFailure {
    SourceFailure {
        source: source.to_owned(),
        disposition,
        retry_after: None,
        labels_only: false,
    }
}

fn throttled(source: &str, seconds: u64) -> SourceFailure {
    SourceFailure {
        retry_after: Some(Duration::from_secs(seconds)),
        ..failure(source, RequestDisposition::Retry)
    }
}

/// A tile of the sources `base` and `live`, with the clock the host hands in.
fn world() -> World {
    let mut world = World::default();
    pass(&mut world, Duration::from_secs(7));
    world
}

/// Makes the request that `ask` names, for everything or for what is due, and lets it end with
/// `failures`. Returns the sources that it asked, `None` for every source.
fn request(world: &mut World, failures: &[SourceFailure]) -> Option<Vec<String>> {
    let only = asked(world, tile(), KIND);
    let attempt = next_attempt(world);
    started(world, tile(), KIND, attempt, only.as_deref());
    completed(
        world,
        TileRequestReport {
            outcome: TileRequestOutcome {
                coords: tile(),
                kind: KIND,
                attempt: Some(attempt),
                disposition: failures
                    .iter()
                    .map(|failure| failure.disposition)
                    .max()
                    .unwrap_or(RequestDisposition::Complete),
            },
            failures: failures.to_vec(),
        },
    );
    only
}

fn change(world: &mut World, source: &str) {
    refresh_tiles_for_sources(world, KIND, &[tile()], &[source.to_owned()]);
}

fn seconds_left(world: &World) -> Option<u64> {
    next_retry_delay(world).map(|delay| delay.as_secs())
}

fn names(sources: &[&str]) -> Option<Vec<String>> {
    Some(sources.iter().map(|&source| source.to_owned()).collect())
}

/// Every source of the tile, as the style names them.
fn whole(world: &World) -> Ask {
    ask(world, tile(), KIND, true, || names(&["base", "live"]))
}

/// The pauses of `base` in seconds, whose requests end with each of `failures`, while the data
/// of `live` changes every second and is asked for alone.
fn pauses_beside_live_data(failures: Vec<SourceFailure>) -> Vec<u64> {
    let mut world = world();
    request(&mut world, &failures[..1]);
    let mut pauses = Vec::new();
    for next in failures.into_iter().skip(1).map(Some).chain([None]) {
        let mut waited = 0;
        loop {
            pass(&mut world, Duration::from_secs(1));
            waited += 1;
            change(&mut world, "live");
            assert!(due(&mut world, tile(), KIND), "live data is due at once");
            if asked(&world, tile(), KIND) != names(&["live"]) {
                break;
            }
            request(&mut world, &[]);
        }
        assert_eq!(asked(&world, tile(), KIND), names(&["base", "live"]));
        pauses.push(waited);
        let Some(next) = next else {
            break;
        };
        request(&mut world, &[next]);
    }
    pauses
}

#[test]
fn a_source_that_failed_waits_out_growing_pauses_beside_live_data() {
    let failed = |disposition, times| vec![failure("base", disposition); times];
    assert_eq!(
        pauses_beside_live_data(failed(RequestDisposition::Failed, 6)),
        [30, 60, 120, 240, 300, 300]
    );
    assert_eq!(
        pauses_beside_live_data(failed(RequestDisposition::Retry, 7)),
        [1, 2, 4, 8, 16, 30, 30]
    );
}

#[test]
fn a_server_that_asks_for_a_longer_pause_gets_it() {
    assert_eq!(
        pauses_beside_live_data(vec![
            throttled("base", 90),
            throttled("base", 1),
            failure("base", RequestDisposition::Retry),
        ]),
        [90, 2, 4],
        "the longer of both pauses counts, and the map's own keeps growing"
    );

    let mut world = world();
    request(&mut world, &[throttled("base", 30)]);
    assert!(awaits_retry(&world), "as near as any temporary failure");
    pass(&mut world, Duration::from_secs(30));
    assert!(due(&mut world, tile(), KIND));
    request(&mut world, &[throttled("base", 31)]);
    assert!(!awaits_retry(&world), "nothing waits so long for a tile");
    assert_eq!(seconds_left(&world), Some(31));
}

#[test]
fn a_request_for_everything_leaves_out_who_waits() {
    let mut world = world();
    request(&mut world, &[failure("base", RequestDisposition::Retry)]);
    assert_eq!(whole(&world), Ask::Only(vec!["live".to_owned()]));
    assert!(holds(&world, tile(), KIND, Some("base")));
    assert!(!holds(&world, tile(), KIND, Some("live")));
    assert!(misses_nothing_yet_left_out(&world));
    assert_eq!(
        ask(&world, tile(), KIND, true, || None),
        Ask::Every,
        "a style whose sources have no names is asked for whole"
    );
    assert_eq!(
        ask(&world, tile(), KIND, true, || names(&["base"])),
        Ask::Nothing
    );
    change(&mut world, "live");
    assert!(due(&mut world, tile(), KIND));
    request(&mut world, &[]);
    assert!(
        misses_what_was_left_out(&world, tile(), KIND),
        "the tile stays incomplete while the base map waits"
    );
    pass(&mut world, Duration::from_secs(1));
    assert!(due(&mut world, tile(), KIND));
    assert_eq!(request(&mut world, &[]), names(&["base"]));
    assert!(!misses_what_was_left_out(&world, tile(), KIND));
    assert!(!waiting(&world, tile(), KIND), "everything came");
}

fn misses_nothing_yet_left_out(world: &World) -> bool {
    !misses_what_was_left_out(world, tile(), KIND)
}

#[test]
fn a_change_mends_a_refusal_and_not_an_outage() {
    for (disposition, own_pause) in [
        (RequestDisposition::Failed, 0),
        (RequestDisposition::Retry, 1),
        (RequestDisposition::Complete, 0),
    ] {
        for everything in [false, true] {
            let mut world = world();
            request(&mut world, &[failure("base", disposition)]);
            if everything {
                refresh_tiles(&mut world, KIND, &[tile()]);
            } else {
                change(&mut world, "base");
            }
            assert_eq!(
                holds(&world, tile(), KIND, Some("base")),
                own_pause > 0,
                "{disposition:?}"
            );
            pass(&mut world, Duration::from_secs(own_pause));
            assert!(due(&mut world, tile(), KIND), "{disposition:?}");
            let only = request(&mut world, &[failure("base", disposition)]);
            assert_eq!(only, if everything { None } else { names(&["base"]) });
            let again = match disposition {
                RequestDisposition::Failed => Some(30),
                RequestDisposition::Retry => Some(2),
                RequestDisposition::Complete => None,
            };
            assert_eq!(
                seconds_left(&world),
                again,
                "only the count of refusals starts anew"
            );
        }
    }
}

#[test]
fn a_change_does_not_wait_longer_than_the_maps_own_pause() {
    let mut world = world();
    request(&mut world, &[throttled("base", 3600)]);
    change(&mut world, "live");
    assert!(due(&mut world, tile(), KIND));
    request(&mut world, &[]);
    assert_eq!(
        seconds_left(&world),
        Some(3600),
        "live data changes nothing"
    );
    change(&mut world, "base");
    assert_eq!(seconds_left(&world), Some(1));
}

#[test]
fn a_glyph_server_does_not_hold_up_new_data() {
    let mut world = world();
    let labels = SourceFailure {
        labels_only: true,
        ..throttled("live", 60)
    };
    request(&mut world, std::slice::from_ref(&labels));
    assert_eq!(seconds_left(&world), Some(60));
    change(&mut world, "live");
    assert!(due(&mut world, tile(), KIND));
    assert_eq!(request(&mut world, &[labels]), names(&["live"]));
    assert!(!misses_what_was_left_out(&world, tile(), KIND));
}

#[test]
fn a_failure_without_a_name_makes_the_whole_request_wait() {
    let mut failures = Failures::default();
    failures.note(Some("base"), RequestDisposition::Failed.into());
    failures.note(None, RequestDisposition::Retry.into());
    failures.note(Some("live"), RequestDisposition::Complete.into());
    let report = failures.into_report(tile(), KIND, Some(1));
    assert!(report.failures.is_empty());
    assert_eq!(report.outcome.disposition, RequestDisposition::Retry);

    let mut world = world();
    started(&mut world, tile(), KIND, 1, None);
    completed(&mut world, report);
    change(&mut world, "live");
    assert!(!due(&mut world, tile(), KIND));
    pass(&mut world, Duration::from_secs(1));
    assert!(due(&mut world, tile(), KIND));
    assert_eq!(asked(&world, tile(), KIND), None);
}

#[test]
fn a_source_that_fails_twice_in_one_request_is_named_once() {
    let mut failures = Failures::default();
    failures.add(Some("base"), RequestDisposition::Failed.into(), true);
    let ending = SourceEnding {
        disposition: RequestDisposition::Retry,
        retry_after: Some(Duration::from_secs(9)),
    };
    failures.add(Some("base"), ending, false);
    let report = failures.into_report(tile(), KIND, None);
    assert_eq!(report.failures, [throttled("base", 9)]);
}

#[test]
fn a_tile_that_leaves_the_view_keeps_the_pauses_of_its_sources() {
    let mut world = world();
    request(&mut world, &[failure("base", RequestDisposition::Failed)]);
    change(&mut world, "live");
    assert!(due(&mut world, tile(), KIND));
    started(&mut world, tile(), KIND, 90, Some(&["live".to_owned()]));
    want(&mut world, KIND, &HashSet::new());
    cancel_unwanted_with_kinds(&mut world, &HashSet::new());
    reschedule_cancelled_kept(&mut world, tile(), KIND);
    assert!(due(&mut world, tile(), KIND));
    assert_eq!(whole(&world), Ask::Only(vec!["live".to_owned()]));
}
