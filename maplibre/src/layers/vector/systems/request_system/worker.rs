//! Source fetching and completion of vector worker requests.

use std::sync::Arc;

use rustc_hash::FxHashSet as HashSet;

use super::{
    group_tile::{decode_group_tile, fetch_raw_group_tile, GroupTile},
    limiter::acquire_heavy_tile_slot,
};

mod provided;
mod source;
use source::process_source;

use crate::{
    coords::WorldTileCoords,
    environment::OffscreenKernel,
    io::{
        apc::{
            run_cpu_bound_replying, AsyncProcedureFuture, AttemptContext, Context, Input,
            IntoMessage, ProcedureError, SendError,
        },
        geometry_index::{LazyMvtIndex, TileIndex},
        source_client::{HttpClient, SourceClient},
        tile_retry::{Failures, RequestDisposition, RequestKind, SourceEnding},
        tile_sources::{matching_groups, SourceLayerGroup, TileKind},
    },
    sdf::assets::{
        fetch_symbol_asset_inputs, pack_symbol_assets, symbol_requests_from_tile,
        SymbolAssetConfig, SymbolAtlas,
    },
    style::{layer::StyleLayer, Style},
    vector::{
        process_vector::process_decoded_vector_tile_with_assets,
        transferables::{LayerIndexed, LayerMissing, TileTessellated, VectorTransferables},
        ProcessVectorContext, ProcessVectorError, VectorTileRequest,
    },
};

/// Fetches, decodes, tessellates, and shapes symbols for one vector tile on a worker.
pub fn fetch_vector_apc<K: OffscreenKernel, T: VectorTransferables, C: Context + Clone + Send>(
    input: Input,
    context: C,
    kernel: K,
) -> AsyncProcedureFuture {
    Box::pin(run_vector_apc::<K, T, C>(input, context, kernel))
}

async fn run_vector_apc<K: OffscreenKernel, T: VectorTransferables, C: Context + Clone + Send>(
    input: Input,
    context: C,
    kernel: K,
) -> Result<(), ProcedureError> {
    let Input {
        coords,
        style,
        attempt,
        overscaled_zoom,
        pixel_ratio,
        only_sources,
        refetch,
    } = input;
    let context = AttemptContext::new(context, attempt);
    let client = kernel.source_client();
    let only_sources: Option<HashSet<String>> =
        only_sources.map(|sources| sources.into_iter().collect());
    let group_list = collect_worker_groups(&style, coords, overscaled_zoom, only_sources.as_ref());
    let mut groups = group_list.into_iter().peekable();
    let mut failed = false;
    let mut failures = Failures::default();
    let mut images =
        provided::TileImages::new(coords, Some(attempt), pixel_ratio, only_sources.is_some());
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    let mut shared_permit: Option<super::limiter::SharedTilePermit> = None;
    let mut state = GroupRunState {
        failed: &mut failed,
        failures: &mut failures,
        images: &mut images,
        #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
        shared_permit: &mut shared_permit,
    };
    while let Some(group) = groups.next() {
        let last_source = groups.peek().is_none() && !*state.failed;
        run_single_group::<T, _, K::HttpClient>(
            &client,
            GroupRunTarget {
                coords,
                style: &style,
                group: &group,
                refetch,
                overscaled_zoom,
                pixel_ratio,
                last_source,
            },
            context.clone(),
            &mut state,
        )
        .await?;
    }
    images
        .report_first(&context)
        .map_err(ProcedureError::Send)?;
    finish::<T, _>(
        &context,
        coords,
        Some(attempt),
        (failed, failures),
        #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
        shared_permit,
    )?;
    // The tile is complete and drawn; its labels are laid out again as images arrive.
    images
        .lay_out_again::<T, _, K::HttpClient>(&client, &style, context)
        .await
        .map_err(ProcedureError::Send)
}

fn collect_worker_groups(
    style: &Style,
    coords: WorldTileCoords,
    overscaled_zoom: u8,
    only_sources: Option<&HashSet<String>>,
) -> Vec<SourceLayerGroup> {
    // Avoid cloning expression trees for unrelated sources and zoom levels.
    let mut group_list = matching_groups(style, TileKind::Vector, |layer, key| {
        only_sources.is_none_or(|only| key.is_some_and(|name| only.contains(name)))
            && crate::style::layer::classify::needed_for_tile_with_layers(
                layer,
                &style.layers,
                style.terrain.is_some(),
                coords,
                overscaled_zoom,
            )
    });
    prioritize_remote_sources(&mut group_list);
    group_list
}

struct GroupRunState<'a> {
    failed: &'a mut bool,
    failures: &'a mut Failures,
    images: &'a mut provided::TileImages,
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    shared_permit: &'a mut Option<super::limiter::SharedTilePermit>,
}

impl GroupRunState<'_> {
    /// Notes that a source of the tile brought nothing to draw.
    fn note_failure(&mut self, ending: SourceEnding, target: &GroupRunTarget<'_>) {
        *self.failed = true;
        // Data the style itself holds stays as it is until the style changes.
        let ending = if target.group.source.is_inline() {
            RequestDisposition::Complete.into()
        } else {
            ending
        };
        self.failures
            .add(target.group.source_name.as_deref(), ending, false);
    }
}

struct GroupRunTarget<'a> {
    coords: WorldTileCoords,
    style: &'a Style,
    group: &'a SourceLayerGroup,
    refetch: bool,
    overscaled_zoom: u8,
    pixel_ratio: f32,
    last_source: bool,
}

impl GroupRunTarget<'_> {
    /// Drops the stored body the tile was made from, which could not be decoded.
    async fn forget_body<H: HttpClient>(&self, client: &SourceClient<H>) {
        let fetched = self.group.source_tile(self.coords);
        client.forget_tile(&fetched, &self.group.source).await;
    }
}

async fn run_single_group<T: VectorTransferables, C: Context + Clone + Send, H: HttpClient>(
    client: &SourceClient<H>,
    target: GroupRunTarget<'_>,
    context: C,
    state: &mut GroupRunState<'_>,
) -> Result<(), ProcedureError> {
    let Some((tile, slot)) =
        fetch_and_decode_group_tile::<T, _, _>(client, &target, context.clone(), state).await?
    else {
        return Ok(());
    };
    let mut heavy_slot = Some(slot);
    let pass = SourcePass {
        last_source: target.last_source,
        overscaled_zoom: target.overscaled_zoom,
        pixel_ratio: target.pixel_ratio,
    };
    match process_source::<T, _, H>(
        tile,
        target.coords,
        target.style,
        client,
        target.group,
        context.clone(),
        (
            source::SourceSlots {
                heavy: &mut heavy_slot,
                #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
                shared: state.shared_permit,
            },
            pass,
        ),
    )
    .await
    {
        Ok(symbols) => state.images.add(symbols),
        Err(ProcessVectorError::SendError(source)) => return Err(ProcedureError::Send(source)),
        Err(ProcessVectorError::SymbolAssets(error)) => {
            tracing::warn!(coords = %target.coords, source = ?target.group.source_name, %error, "symbol assets unavailable");
            state.failures.add(
                target.group.source_name.as_deref(),
                SourceEnding {
                    disposition: RequestDisposition::Retry,
                    retry_after: error.retry_after,
                },
                true,
            );
        }
        Err(error @ (ProcessVectorError::Decoding { .. } | ProcessVectorError::CpuWork(_))) => {
            tracing::warn!(coords = %target.coords, source = ?target.group.source_name, %error, "invalid vector tile");
            if matches!(error, ProcessVectorError::Decoding { .. }) {
                target.forget_body(client).await;
            }
            state.note_failure(RequestDisposition::Failed.into(), &target);
            source_failed::<T, _>(target.coords, &target.group.layers, &context)
                .map_err(ProcedureError::Send)?;
        }
    }
    Ok(())
}

async fn fetch_and_decode_group_tile<
    T: VectorTransferables,
    C: Context + Clone + Send,
    H: HttpClient,
>(
    client: &SourceClient<H>,
    target: &GroupRunTarget<'_>,
    context: C,
    state: &mut GroupRunState<'_>,
) -> Result<Option<(GroupTile, super::limiter::HeavyTileSlot)>, ProcedureError> {
    if target.group.has_nothing_at(target.coords) {
        source_empty::<T, _>(target.coords, &target.group.layers, &context)
            .map_err(ProcedureError::Send)?;
        return Ok(None);
    }
    let raw_tile = match fetch_raw_group_tile(client, target.coords, target.group, target.refetch)
        .await
    {
        Ok(raw_tile) => raw_tile,
        Err(error) if error.is_not_found() => {
            tracing::debug!(coords = %target.coords, source = ?target.group.source_name, "no vector tile at the source; its layers are empty");
            source_empty::<T, _>(target.coords, &target.group.layers, &context)
                .map_err(ProcedureError::Send)?;
            return Ok(None);
        }
        Err(error) => {
            tracing::warn!(coords = %target.coords, source = ?target.group.source_name, error = %error.describe(), "vector tile unavailable");
            state.note_failure(SourceEnding::from(&error), target);
            source_failed::<T, _>(target.coords, &target.group.layers, &context)
                .map_err(ProcedureError::Send)?;
            return Ok(None);
        }
    };
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    if state.shared_permit.is_none() {
        *state.shared_permit = Some(super::limiter::acquire_shared_tile_permit().await);
    }
    let heavy_slot = acquire_heavy_tile_slot().await;
    let promote_id = target
        .group
        .source_name
        .as_deref()
        .and_then(|name| target.style.source_promote_id(name));
    let ending = match decode_group_tile(
        client,
        raw_tile,
        target.coords,
        &target.group.layers,
        promote_id,
    ) {
        Ok(tile) => return Ok(Some((tile, heavy_slot))),
        Err(error) => {
            tracing::warn!(coords = %target.coords, source = ?target.group.source_name, error = %error.describe(), "vector tile unavailable");
            SourceEnding::from(&error)
        }
    };
    target.forget_body(client).await;
    state.note_failure(ending, target);
    source_failed::<T, _>(target.coords, &target.group.layers, &context)
        .map_err(ProcedureError::Send)?;
    Ok(None)
}

/// How one source of a tile is processed.
struct SourcePass {
    /// Whether no other source follows, so this one completes the tile.
    last_source: bool,
    /// The zoom the tile is magnified to, or zero.
    overscaled_zoom: u8,
    /// Device pixels per layout pixel, which provided images are made for.
    pixel_ratio: f32,
}

/// Reports every layer of a source as missing from the tile, which clears what an earlier
/// generation drew there.
fn source_empty<T: VectorTransferables, C: Context>(
    coords: WorldTileCoords,
    layers: &[StyleLayer],
    context: &C,
) -> Result<(), SendError> {
    for layer in layers {
        if let Some(source_layer) = &layer.source_layer {
            context.send_back(T::LayerMissing::build_from(coords, source_layer.clone()))?;
        }
    }
    Ok(())
}

fn source_failed<T: VectorTransferables, C: Context>(
    coords: WorldTileCoords,
    layers: &[StyleLayer],
    context: &C,
) -> Result<(), SendError> {
    source_empty::<T, C>(coords, layers, context)?;
    context.send_back(T::TileTessellated::build_failed(coords, true))
}

/// Tessellates the requested layers of one source's decoded tile off the fetching threads,
/// replying with their geometry as it is made.
async fn tessellate<T: VectorTransferables, C: Context + Send>(
    context: C,
    (emit_partial, index_geometry, has_dem_source): (bool, bool, bool),
    (tile, request): (
        Arc<crate::vector::process_vector::DecodedVectorTile>,
        VectorTileRequest,
    ),
    (promote_id, feature_state): (
        Option<crate::style::source::PromoteId>,
        Option<crate::style::feature_state::SourceFeatureState>,
    ),
    atlas: Arc<SymbolAtlas>,
) -> Result<(), ProcessVectorError> {
    run_cpu_bound_replying(context, move |context| {
        let mut processor = source_processor::<T, _>(context, emit_partial)
            .with_has_dem_source(has_dem_source)
            .with_source_feature_state(promote_id, feature_state);
        if !index_geometry {
            processor = processor.without_indexing();
        }
        process_decoded_vector_tile_with_assets(&tile, request, &mut processor, atlas)
    })
    .await
    .map_err(ProcessVectorError::CpuWork)?
}

fn source_processor<T: VectorTransferables, C: Context>(
    context: C,
    emit_partial: bool,
) -> ProcessVectorContext<T, C> {
    let processor = ProcessVectorContext::new(context).with_pending_symbols();
    if emit_partial {
        processor
    } else {
        processor.without_completion()
    }
}

fn finish<T: VectorTransferables, C: Context>(
    context: &C,
    coords: WorldTileCoords,
    attempt: Option<u64>,
    (failed, failures): (bool, Failures),
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))] permit: Option<
        super::limiter::SharedTilePermit,
    >,
) -> Result<(), ProcedureError> {
    // An attempt that retries could not read its symbols' assets: its geometry is complete,
    // but it built no symbols.
    let completion = if failed {
        T::TileTessellated::build_failed(coords, false)
    } else if failures.disposition() == RequestDisposition::Retry {
        T::TileTessellated::build_symbols_unavailable(coords)
    } else {
        T::TileTessellated::build_from(coords)
    };
    context
        .send_back(completion)
        .map_err(ProcedureError::Send)?;
    let outcome = IntoMessage::into(failures.into_report(coords, RequestKind::Vector, attempt));
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    let outcome = match permit {
        Some(permit) => outcome.with_shared_permit(permit),
        None => outcome,
    };
    context.send_back(outcome).map_err(ProcedureError::Send)
}

fn prioritize_remote_sources(groups: &mut [SourceLayerGroup]) {
    groups.sort_by_key(|group| {
        matches!(group.source, crate::io::source_type::SourceType::GeoJson(_))
    });
}

#[cfg(test)]
mod tests;
