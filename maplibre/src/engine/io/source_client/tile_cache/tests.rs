use super::*;

/// Requests that share one download get its failure through the asset cache, and none of them
/// is to ask a server earlier than it wants.
#[test]
fn a_failure_comes_out_of_the_asset_cache_as_it_went_in() {
    let transport = |retryable, retry_after| CachedTileFailure::Transport {
        retryable,
        retry_after,
        message: "no answer".to_owned(),
    };
    for failure in [
        CachedTileFailure::NotFound,
        CachedTileFailure::Decode("no picture".to_owned()),
        transport(false, None),
        transport(true, None),
        transport(true, Some(Duration::from_secs(120))),
    ] {
        let shared = failure.clone().into_asset_failure();
        assert_eq!(CachedTileFailure::from_asset_failure(shared), failure);
    }
}
