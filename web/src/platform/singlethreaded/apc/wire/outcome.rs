//! Wire form of a tile request's final report: a fixed header, then each source that failed.

#[cfg(any(test, feature = "renderer"))]
use std::time::Duration;

use maplibre::io::tile_retry::{RequestDisposition, RequestKind, TileRequestReport};
#[cfg(any(test, feature = "renderer"))]
use maplibre::{
    coords::{WorldTileCoords, ZoomLevel},
    io::tile_retry::{SourceFailure, TileRequestOutcome},
};

#[cfg(any(test, feature = "renderer"))]
use super::provided::read_string;

/// Stands for a server that asked for no pause.
const NO_PAUSE: u64 = u64::MAX;

fn disposition_code(disposition: RequestDisposition) -> u8 {
    match disposition {
        RequestDisposition::Complete => 0,
        RequestDisposition::Retry => 1,
        RequestDisposition::Failed => 2,
    }
}

#[cfg(any(test, feature = "renderer"))]
fn disposition_of(code: u8) -> Option<RequestDisposition> {
    match code {
        0 => Some(RequestDisposition::Complete),
        1 => Some(RequestDisposition::Retry),
        2 => Some(RequestDisposition::Failed),
        _ => None,
    }
}

pub(super) fn encode_report(report: &TileRequestReport) -> Vec<u8> {
    let outcome = &report.outcome;
    let failures = &report.failures;
    let named: usize = failures.iter().map(|failure| failure.source.len()).sum();
    let mut out = Vec::with_capacity(20 + failures.len() * 14 + named);
    out.extend_from_slice(&outcome.coords.x.to_le_bytes());
    out.extend_from_slice(&outcome.coords.y.to_le_bytes());
    out.push(u8::from(outcome.coords.z));
    out.push(match outcome.kind {
        RequestKind::Raster => 0,
        RequestKind::Dem => 1,
        RequestKind::Vector => 2,
    });
    out.push(disposition_code(outcome.disposition));
    out.push(u8::from(outcome.attempt.is_some()));
    out.extend_from_slice(&outcome.attempt.unwrap_or(0).to_le_bytes());
    for failure in failures {
        let millis = failure.retry_after.map(|pause| pause.as_millis());
        let pause = millis.map_or(NO_PAUSE, |millis| u64::try_from(millis).unwrap_or(NO_PAUSE));
        out.extend_from_slice(&(failure.source.len() as u32).to_le_bytes());
        out.extend_from_slice(failure.source.as_bytes());
        out.push(disposition_code(failure.disposition));
        out.push(u8::from(failure.labels_only));
        out.extend_from_slice(&pause.to_le_bytes());
    }
    out
}

#[cfg(any(test, feature = "renderer"))]
pub(super) fn decode_report(slice: &[u8]) -> Option<TileRequestReport> {
    let (bytes, mut rest) = slice.split_first_chunk::<20>()?;
    let coords = WorldTileCoords {
        x: i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        y: i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        z: ZoomLevel::new(bytes[8]),
    };
    let kind = match bytes[9] {
        0 => RequestKind::Raster,
        1 => RequestKind::Dem,
        2 => RequestKind::Vector,
        _ => return None,
    };
    let attempt = match bytes[11] {
        0 => None,
        1 => Some(u64::from_le_bytes([
            bytes[12], bytes[13], bytes[14], bytes[15], bytes[16], bytes[17], bytes[18], bytes[19],
        ])),
        _ => return None,
    };
    let mut failures = Vec::new();
    while !rest.is_empty() {
        failures.push(read_failure(&mut rest)?);
    }
    Some(TileRequestReport {
        outcome: TileRequestOutcome {
            coords,
            kind,
            attempt,
            disposition: disposition_of(bytes[10])?,
        },
        failures,
    })
}

#[cfg(any(test, feature = "renderer"))]
fn read_failure(rest: &mut &[u8]) -> Option<SourceFailure> {
    let source = read_string(rest)?;
    let ([disposition, labels_only], after) = rest.split_first_chunk::<2>()?;
    let (pause, after) = after.split_first_chunk::<8>()?;
    *rest = after;
    let pause = u64::from_le_bytes(*pause);
    Some(SourceFailure {
        source,
        disposition: disposition_of(*disposition)?,
        retry_after: (pause != NO_PAUSE).then(|| Duration::from_millis(pause)),
        labels_only: match labels_only {
            0 => false,
            1 => true,
            _ => return None,
        },
    })
}
