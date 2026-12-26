//! One frame's work on the structures: reuses what is still valid and prepares as much of the
//! rest as the frame allows.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{
    dem_sig_near, marker_ground, CachedEntry, CachedProfiles, EntryKey, EntryStamp,
    FrameStructures, Staging,
};
use crate::{
    coords::WorldTileCoords,
    style::layer::StyleLayer,
    tcs::tiles::Tiles,
    terrain::{coverage::TerrainCoverageIndex, dem_lookup::DemLookup, source::DemSource},
    vector::{
        content,
        structures::{
            bucket_signature, is_pure_msl_bucket,
            staging::{StagedBuffer, FRAME_VERTICES},
            structure_pacing_reached, DemSampleContext, SpatialBuffer, StructureKind,
        },
        AvailableVectorLayerBucket,
    },
};

struct StructurePass<'a> {
    tiles: &'a Tiles,
    drawn: Option<&'a TerrainCoverageIndex>,
    dem: &'a DemSource,
    pacing: (bool, bool),
    frame_now: u64,
    all: Vec<SpatialBuffer>,
    dirty: Vec<SpatialBuffer>,
    deferred_geometry: Vec<EntryKey>,
    /// Tiles with work left for a later frame, in the order they were visited.
    waiting: Vec<WorldTileCoords>,
    rebuilt_count: usize,
    #[cfg(not(target_arch = "wasm32"))]
    started: std::time::Instant,
    #[cfg(target_arch = "wasm32")]
    started: (),
    /// Vertices this frame may still prepare; reused buffers cost none.
    allowance: usize,
    dem_lookup: Option<DemLookup<'a>>,
}

/// A bucket that needs its vertices on the terrain.
#[derive(Clone, Copy)]
struct Structure<'a> {
    coords: WorldTileCoords,
    bucket: &'a AvailableVectorLayerBucket,
    layer: &'a StyleLayer,
    kind: StructureKind,
    stamp: EntryStamp,
}

impl Structure<'_> {
    fn key(&self) -> EntryKey {
        (self.coords, self.layer.id.clone())
    }
}

impl<'a> StructurePass<'a> {
    fn new(
        (tiles, drawn, dem): (&'a Tiles, Option<&'a TerrainCoverageIndex>, &'a DemSource),
        pacing: (bool, bool),
        frame_now: u64,
    ) -> Self {
        Self {
            tiles,
            drawn,
            dem,
            pacing,
            frame_now,
            all: Vec::new(),
            dirty: Vec::new(),
            deferred_geometry: Vec::new(),
            waiting: Vec::new(),
            rebuilt_count: 0,
            #[cfg(not(target_arch = "wasm32"))]
            started: std::time::Instant::now(),
            #[cfg(target_arch = "wasm32")]
            started: (),
            allowance: FRAME_VERTICES,
            dem_lookup: None,
        }
    }

    /// Publishes the buffer an earlier frame prepared from the same geometry, terrain and style.
    fn reuse(
        &mut self,
        entries: &mut FxHashMap<EntryKey, CachedEntry>,
        structure: Structure<'_>,
    ) -> bool {
        let key = structure.key();
        let Some(existing) = entries
            .get_mut(&key)
            .filter(|existing| existing.stamp == structure.stamp)
        else {
            return false;
        };
        existing.last_used_frame = self.frame_now;
        self.all.push((key.0, key.1, Arc::clone(&existing.buffer)));
        true
    }

    /// Leaves a structure for a later frame. Its last buffer stays up while its geometry is the
    /// same; without one the tile's upload waits, since raw heights would show off the ground.
    fn defer(&mut self, entries: &mut FxHashMap<EntryKey, CachedEntry>, structure: Structure<'_>) {
        let key = structure.key();
        if self.waiting.last() != Some(&key.0) {
            self.waiting.push(key.0);
        }
        if let Some(existing) = entries.get_mut(&key)
            && existing.stamp.1 == structure.stamp.1
        {
            existing.last_used_frame = self.frame_now;
            self.all.push((key.0, key.1, Arc::clone(&existing.buffer)));
        } else {
            entries.remove(&key);
            self.deferred_geometry.push(key);
        }
    }

    /// Whether the frame has room to work on a structure now. One no frame can finish needs the
    /// staging, which stays with the structure that has it.
    fn admits(
        &self,
        staging: &mut Option<Staging>,
        structure: Structure<'_>,
        tile_started: bool,
    ) -> bool {
        let staged_here = staging
            .as_ref()
            .filter(|staged| staged.key.0 == structure.coords && staged.key.1 == structure.layer.id)
            .map(|staged| staged.stamp == structure.stamp);
        if staged_here == Some(false) {
            // Begun from geometry or terrain that has changed since. The frame leaves the staging
            // free, so that a structure which keeps changing does not hold it against others.
            *staging = None;
            return false;
        }
        if !tile_started && structure_pacing_reached(self.rebuilt_count, self.pacing, &self.started)
        {
            return false;
        }
        let count = structure.bucket.buffer.vertices.len();
        if count > FRAME_VERTICES {
            self.allowance > 0 && (staged_here == Some(true) || staging.is_none())
        } else {
            count <= self.allowance
        }
    }

    fn prepare(&mut self, cache: &mut CachedProfiles, structure: Structure<'_>) {
        let key = structure.key();
        let mut staged = match cache.staging.take_if(|staged| staged.key == key) {
            Some(staged) => staged.buffer,
            None => StagedBuffer::new(structure.bucket),
        };
        let (tiles, dem) = (self.tiles, self.dem);
        let ctx = DemSampleContext {
            tiles,
            lookup: self
                .dem_lookup
                .get_or_insert_with(|| DemLookup::build(tiles, dem)),
            drawn: self.drawn,
        };
        self.rebuilt_count = self.rebuilt_count.wrapping_add(1);
        let done = staged.advance(
            structure.coords,
            structure.bucket,
            (structure.layer, structure.kind),
            &ctx,
            &mut self.allowance,
        );
        if !done {
            cache.staging = Some(Staging {
                key,
                stamp: structure.stamp,
                buffer: staged,
            });
            self.defer(&mut cache.entries, structure);
            return;
        }
        let buffer = Arc::new(staged.into_buffer());
        self.dirty.push((key.0, key.1.clone(), Arc::clone(&buffer)));
        self.all.push((key.0, key.1.clone(), Arc::clone(&buffer)));
        cache.entries.insert(
            key,
            CachedEntry {
                stamp: structure.stamp,
                buffer,
                last_used_frame: self.frame_now,
            },
        );
    }

    fn visit_tile(&mut self, cache: &mut CachedProfiles, coords: WorldTileCoords) {
        // Taken out while the pass writes the other parts of the cache.
        let Some(meta) = cache.style_meta.take() else {
            return;
        };
        let mut tile_started = false;
        let mut marker_sig = None;
        let tile_dem_sig = dem_sig_near(coords, &cache.dem_sigs);
        let tiles = self.tiles;
        let replacement_rev = tiles
            .query::<&content::LayerReplacements>(coords)
            .map_or(0, |pending| pending.revision);
        for bucket in content::vector_layers(tiles, coords) {
            let Some((layer, kind)) = meta.layers_by_id.get(&bucket.style_layer_id) else {
                continue;
            };
            if bucket.buffer.vertices.is_empty() {
                continue;
            }
            let marker_sig = if matches!(kind, StructureKind::Marker) {
                marker_sig
                    .get_or_insert_with(|| {
                        self.drawn
                            .and_then(|drawn| marker_ground::signature(drawn, coords))
                    })
                    .unwrap_or_else(|| cache.marker_ground_of(&(coords, layer.id.clone())))
            } else {
                0
            };
            let structure = Structure {
                coords,
                bucket,
                layer,
                kind: *kind,
                stamp: (
                    meta.digest,
                    bucket_signature(bucket, replacement_rev),
                    tile_dem_sig,
                    marker_sig,
                ),
            };
            if self.reuse(&mut cache.entries, structure)
                || is_pure_msl_bucket(*kind, &bucket.buffer.vertices)
            {
                continue;
            }
            if self.admits(&mut cache.staging, structure, tile_started) {
                tile_started = true;
                self.prepare(cache, structure);
            } else {
                self.defer(&mut cache.entries, structure);
            }
        }
        cache.style_meta = Some(meta);
    }
}

pub(super) fn collect_structures(
    (tiles, drawn, dem): (&Tiles, Option<&TerrainCoverageIndex>, &DemSource),
    sources: &[WorldTileCoords],
    pacing: (bool, bool),
    cache: &mut CachedProfiles,
) -> FrameStructures {
    let mut pass = StructurePass::new((tiles, drawn, dem), pacing, cache.frame_counter);
    if cache
        .staging
        .as_ref()
        .is_some_and(|staging| !sources.contains(&staging.key.0))
    {
        cache.staging = None;
    }
    let first = cache
        .first_tile
        .and_then(|first| sources.iter().position(|coords| *coords == first))
        .unwrap_or(0);
    let (before, from_first) = sources.split_at(first);
    for coords in from_first {
        pass.visit_tile(cache, *coords);
    }
    let visited_first = pass.all.len();
    for coords in before {
        pass.visit_tile(cache, *coords);
    }
    // The list keeps the order of the sources, whichever tile went first.
    pass.all.rotate_left(visited_first);
    // Turns pass on: the tile this frame started with goes first again only if no other waits.
    let started_with = from_first.first();
    cache.first_tile = pass
        .waiting
        .iter()
        .find(|coords| Some(*coords) != started_with)
        .or(pass.waiting.first())
        .copied();
    FrameStructures {
        all: Arc::new(pass.all),
        dirty: pass.dirty,
        deferred_geometry: pass.deferred_geometry,
        deferred: !pass.waiting.is_empty(),
    }
}
