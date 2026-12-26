//! Changes the resolution of drapes while their tiles stay covered.
//!
//! A tile wants another resolution when the map's drape size changes and when its distance
//! rank does. Its drape keeps showing until the frame that draws it anew, so that a change
//! which touches more tiles than a frame may draw uncovers none of them.

use super::{drapes::create_drape_texture, TerrainResources, MIN_DRAPE_SIZE};
use crate::{
    coords::WorldTileCoords,
    render::{resource::MipmapGenerator, settings::TerrainDrapeMode},
    terrain::drape_cache::DrapeCache,
};

/// What ranks the resolution of a tile's drape.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DrapeTier {
    /// Place of the tile among the frame's targets, nearest first.
    pub(crate) rank: usize,
    /// Whether the drape is prepared ahead of the view.
    pub(crate) prefetch: bool,
    /// Whether the host is short of memory.
    pub(crate) tight_memory: bool,
    /// Whether the view moves or looks far down its tiles, which caps the nearest ones.
    pub(crate) steep_pitch: bool,
}

impl TerrainResources {
    /// Updates the active [`TerrainDrapeMode`]. Switching to
    /// [`TerrainDrapeMode::ProceduralRelief`] releases the drapes and their attachments at
    /// once. Another drape size releases the spare textures and attachments above it, while
    /// tiles keep their drapes until each is drawn at its new size.
    pub fn set_drape_mode(&mut self, device: &wgpu::Device, mode: TerrainDrapeMode) {
        let max_dim = device.limits().max_texture_dimension_2d.max(MIN_DRAPE_SIZE);
        match mode {
            TerrainDrapeMode::ProceduralRelief(style) => {
                self.drape_mode = TerrainDrapeMode::ProceduralRelief(style);
                self.drape_size = 0;
                self.drape_scratches.clear();
                self.drapes = DrapeCache::default();
                self.drape_retain_state.clear();
                self.bind_groups.clear();
            }
            TerrainDrapeMode::Draped { edge_px } => {
                let clamped = edge_px.clamp(MIN_DRAPE_SIZE, max_dim);
                if self.drape_size != clamped {
                    self.drape_size = clamped;
                    self.drape_scratches.retain(|(size, _)| *size <= clamped);
                    self.discard_oversized_spares();
                    self.drape_retain_state.clear();
                }
                self.drape_mode = TerrainDrapeMode::Draped { edge_px: clamped };
                if self.mipmaps.is_none() {
                    self.mipmaps = Some(MipmapGenerator::new(device, self.color_format));
                }
            }
        }
    }

    /// Drops the parked and spare drape textures above the map's drape size.
    pub(super) fn discard_oversized_spares(&mut self) {
        let largest = self.drape_size;
        self.drapes
            .discard_spares(|drape| drape.extent_px() > largest);
    }

    /// Edge in pixels the drape of a tile is drawn at. Where the pixels the tile covers are
    /// known, they decide, and short memory or a tile ahead of the view only makes it smaller.
    pub(crate) fn tier_edge_px(&self, coords: WorldTileCoords, tier: DrapeTier) -> u32 {
        super::on_screen::tier_edge(self.on_screen_edge_px(coords), self.drape_size, tier)
    }

    /// Whether a drape of `edge_px` serves `tier`: no coarser than the tier asks for, which a
    /// drape prepared ahead of the view may be, and no finer than the tile keeps.
    pub(super) fn edge_fits(&self, coords: WorldTileCoords, edge_px: u32, tier: DrapeTier) -> bool {
        edge_px <= self.most_edge_px(coords)
            && (tier.prefetch || edge_px >= self.tier_edge_px(coords, tier))
    }

    /// Whether the tile's drape serves `tier`.
    pub(crate) fn drape_fits(&self, coords: WorldTileCoords, tier: DrapeTier) -> bool {
        self.drape_edge_px(coords)
            .is_some_and(|edge_px| self.edge_fits(coords, edge_px, tier))
    }

    /// Gives a held tile a texture of the resolution `tier` asks for, to be drawn into in this
    /// frame. The old texture is kept as a spare one only while `keep_spare` holds.
    pub(crate) fn resize_drape(
        &mut self,
        device: &wgpu::Device,
        coords: WorldTileCoords,
        fingerprint: u64,
        tier: DrapeTier,
        keep_spare: bool,
    ) {
        let (largest, format) = (self.drape_size, self.color_format);
        let edge_px = self.tier_edge_px(coords, tier);
        self.drapes.replace_texture(
            (self.drape_view, coords),
            fingerprint,
            |old| keep_spare && old.extent_px() <= largest,
            |spare| spare.extent_px() == edge_px,
            || create_drape_texture(device, format, edge_px),
        );
    }
}
