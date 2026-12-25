//! Exchanges a drape's texture for one of another resolution.

use super::DrapeCache;

impl<T, K: Copy + Eq + std::hash::Hash> DrapeCache<T, K> {
    /// Gives a held tile another texture, a spare one `reusable` accepts or a new one, for a
    /// caller that draws `fingerprint`'s content into it in the same frame. The old texture
    /// becomes spare if `spare` accepts it and is dropped otherwise, so no more are held.
    pub fn replace_texture(
        &mut self,
        coords: K,
        fingerprint: u64,
        spare: impl Fn(&T) -> bool,
        reusable: impl Fn(&T) -> bool,
        create: impl FnOnce() -> T,
    ) {
        let Some(entry) = self.entries.get_mut(&coords) else {
            return;
        };
        let texture = match self.free.iter().rposition(reusable) {
            Some(index) => self.free.swap_remove(index),
            None => create(),
        };
        let old = std::mem::replace(&mut entry.texture, texture);
        entry.fingerprint = Some(fingerprint);
        entry.has_content = true;
        if spare(&old) && self.total_textures() < super::HARD_MAX_DRAPE_TEXTURES {
            self.recycle_to_free(old);
        }
    }

    /// Drops the parked and spare textures `refused` picks.
    pub fn discard_spares(&mut self, refused: impl Fn(&T) -> bool) {
        self.parked.retain(|(_, entry)| !refused(&entry.texture));
        self.free.retain(|texture| !refused(texture));
    }
}

#[cfg(test)]
mod tests {
    use crate::terrain::drape_cache::{DrapeCache, DrapeState};

    /// Acquires `key` for a tile that wants a texture of `edge`.
    fn acquire(cache: &mut DrapeCache<u32, u8>, key: u8, print: u64, edge: u32) -> DrapeState {
        cache.acquire_matching(key, print, true, |e| *e == edge, |e| *e == edge, || edge)
    }

    #[test]
    fn a_drape_of_another_size_shows_until_it_is_replaced() {
        let mut cache = DrapeCache::default();
        assert_eq!(acquire(&mut cache, 1, 7, 1024), DrapeState::New);
        for _ in 0..3 {
            assert_eq!(acquire(&mut cache, 1, 7, 512), DrapeState::Resize);
            assert_eq!(cache.get(1), Some(&1024));
        }
        cache.replace_texture(1, 7, |_| false, |e| *e == 512, || 512);
        assert_eq!(acquire(&mut cache, 1, 7, 512), DrapeState::Unchanged);
        assert_eq!((cache.get(1), cache.total_textures()), (Some(&512), 1));
    }

    #[test]
    fn a_source_change_is_not_hidden_by_a_waiting_resize() {
        let mut cache = DrapeCache::default();
        acquire(&mut cache, 1, 7, 1024);
        assert_eq!(acquire(&mut cache, 1, 7, 512), DrapeState::Resize);
        assert_eq!(acquire(&mut cache, 1, 8, 512), DrapeState::Changed);
        // Left undrawn, it stays changed, whatever its size.
        cache.defer(1, DrapeState::Changed);
        assert_eq!(acquire(&mut cache, 1, 8, 512), DrapeState::Changed);
        cache.replace_texture(1, 8, |_| false, |e| *e == 512, || 512);
        assert_eq!(acquire(&mut cache, 1, 8, 512), DrapeState::Unchanged);
    }

    #[test]
    fn a_drape_never_drawn_is_not_kept_for_its_size() {
        let mut cache = DrapeCache::default();
        acquire(&mut cache, 1, 7, 1024);
        cache.defer(1, DrapeState::New);
        assert_eq!(acquire(&mut cache, 1, 7, 512), DrapeState::New);
        assert_eq!(cache.get(1), Some(&512));
    }

    #[test]
    fn a_replaced_texture_serves_another_tile_and_refused_spares_are_dropped() {
        let mut cache = DrapeCache::default();
        acquire(&mut cache, 1, 7, 256);
        cache.replace_texture(1, 7, |_| true, |e| *e == 512, || 512);
        assert_eq!(cache.free_len(), 1);
        acquire(&mut cache, 2, 7, 256);
        assert_eq!(cache.free_len(), 0, "the spare is taken");
        cache.retain(|key| *key == 2);
        assert_eq!(cache.parked_len(), 1);
        cache.discard_spares(|e| *e > 256);
        assert_eq!((cache.parked_len(), cache.get(2)), (0, Some(&256)));
    }
}
