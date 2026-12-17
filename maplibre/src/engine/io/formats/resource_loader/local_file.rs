//! Local `file://` whole-file and byte-range reader for native platforms.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::io::source_client::{ByteRange, RangeOutOfBounds, SourceFetchError};

const MAX_CACHED_LOCAL_FILES: usize = 32;

struct CachedLocalFile {
    path: PathBuf,
    file: Arc<std::fs::File>,
    size_u64: u64,
}

/// Bounded LRU cache of open local file descriptors so range reads avoid exhausting OS FD limits.
#[derive(Default)]
pub(super) struct LocalFileCache {
    /// Ordered from least-recently-used at index `0` to most-recently-used at the back.
    entries: Vec<CachedLocalFile>,
}

impl LocalFileCache {
    fn get_and_touch(&mut self, path: &Path) -> Option<(Arc<std::fs::File>, u64)> {
        let pos = self.entries.iter().position(|entry| entry.path == path)?;
        let entry = self.entries.remove(pos);
        let result = (Arc::clone(&entry.file), entry.size_u64);
        self.entries.push(entry);
        Some(result)
    }

    fn insert(&mut self, path: PathBuf, file: Arc<std::fs::File>, size_u64: u64) {
        if let Some(pos) = self.entries.iter().position(|entry| entry.path == path) {
            self.entries.remove(pos);
        } else if self.entries.len() >= MAX_CACHED_LOCAL_FILES {
            self.entries.remove(0);
        }
        self.entries.push(CachedLocalFile {
            path,
            file,
            size_u64,
        });
    }

    #[cfg(unix)]
    fn remove(&mut self, path: &Path) {
        if let Some(pos) = self.entries.iter().position(|entry| entry.path == path) {
            self.entries.remove(pos);
        }
    }
}

pub(super) fn load_local_file(
    local_files: &Mutex<LocalFileCache>,
    url: &str,
    raw_path: &str,
    range: Option<ByteRange>,
) -> Result<Vec<u8>, SourceFetchError> {
    let stripped = raw_path.strip_prefix("localhost").unwrap_or(raw_path);
    #[cfg(windows)]
    let stripped = if stripped.as_bytes().get(2) == Some(&b':') {
        stripped.strip_prefix('/').unwrap_or(stripped)
    } else {
        stripped
    };
    let decoded = percent_decode_path(stripped);

    match range {
        None => std::fs::read(&decoded).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                SourceFetchError::not_found(url)
            } else {
                SourceFetchError(Box::new(err))
            }
        }),
        Some(range) => read_local_range(local_files, url, &decoded, range),
    }
}

fn open_cached_file(
    local_files: &Mutex<LocalFileCache>,
    url: &str,
    decoded: &Path,
) -> Result<(Arc<std::fs::File>, u64), SourceFetchError> {
    {
        let mut guard = crate::util::sync::lock_unpoisoned(local_files);
        if let Some(entry) = guard.get_and_touch(decoded) {
            return Ok(entry);
        }
    }
    let file = std::fs::File::open(decoded).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            SourceFetchError::not_found(url)
        } else {
            SourceFetchError(Box::new(err))
        }
    })?;
    let size_u64 = file
        .metadata()
        .map_err(|err| SourceFetchError(Box::new(err)))?
        .len();
    let handle = Arc::new(file);
    let mut guard = crate::util::sync::lock_unpoisoned(local_files);
    guard.insert(decoded.to_path_buf(), Arc::clone(&handle), size_u64);
    Ok((handle, size_u64))
}

fn read_local_range(
    local_files: &Mutex<LocalFileCache>,
    url: &str,
    decoded: &Path,
    range: ByteRange,
) -> Result<Vec<u8>, SourceFetchError> {
    let (file, size_u64) = open_cached_file(local_files, url, decoded)?;
    let end = range.offset.saturating_add(range.length);
    if end > size_u64 {
        return Err(SourceFetchError(Box::new(RangeOutOfBounds {
            url: url.to_owned(),
            offset: range.offset,
            end,
            size: usize::try_from(size_u64).unwrap_or(usize::MAX),
        })));
    }
    let len = usize::try_from(range.length).map_err(|err| SourceFetchError(Box::new(err)))?;
    let mut buf = vec![0_u8; len];
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        if let Err(err) = file.read_exact_at(&mut buf, range.offset) {
            crate::util::sync::lock_unpoisoned(local_files).remove(decoded);
            return Err(SourceFetchError(Box::new(err)));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        use std::io::{Read, Seek, SeekFrom};
        let mut fresh =
            std::fs::File::open(decoded).map_err(|err| SourceFetchError(Box::new(err)))?;
        fresh
            .seek(SeekFrom::Start(range.offset))
            .map_err(|err| SourceFetchError(Box::new(err)))?;
        fresh
            .read_exact(&mut buf)
            .map_err(|err| SourceFetchError(Box::new(err)))?;
    }
    Ok(buf)
}

fn percent_decode_path(input: &str) -> PathBuf {
    let decoded = crate::io::source_client::request::percent_decode_bytes(input);
    PathBuf::from(String::from_utf8_lossy(&decoded).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_file_cache_evicts_lru_above_capacity_and_rereads_range() {
        let dir = std::env::temp_dir().join(format!(
            "maplibre_local_file_lru_{}_{}",
            std::process::id(),
            MAX_CACHED_LOCAL_FILES
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let cache = Mutex::new(LocalFileCache::default());

        let total = MAX_CACHED_LOCAL_FILES + 5;
        let mut paths = Vec::with_capacity(total);
        for idx in 0..total {
            let path = dir.join(format!("file_{idx:02}.bin"));
            let payload = format!("payload-{idx:02}-abcdefgh");
            std::fs::write(&path, payload.as_bytes()).expect("write temp file");
            let url = format!("file://{}", path.display());
            let slice = read_local_range(
                &cache,
                &url,
                &path,
                ByteRange {
                    offset: 8,
                    length: 2,
                },
            )
            .expect("range read");
            assert_eq!(slice, format!("{idx:02}").as_bytes());
            paths.push(path);
        }

        let guard = crate::util::sync::lock_unpoisoned(&cache);
        assert_eq!(guard.entries.len(), MAX_CACHED_LOCAL_FILES);
        assert_eq!(guard.entries[0].path, paths[total - MAX_CACHED_LOCAL_FILES]);
        drop(guard);

        let url0 = format!("file://{}", paths[0].display());
        let reread = read_local_range(
            &cache,
            &url0,
            &paths[0],
            ByteRange {
                offset: 0,
                length: 10,
            },
        )
        .expect("re-open evicted file");
        assert_eq!(reread, b"payload-00");
        assert_eq!(
            crate::util::sync::lock_unpoisoned(&cache).entries.len(),
            MAX_CACHED_LOCAL_FILES
        );

        assert!(std::fs::remove_dir_all(&dir).is_ok());
    }
}
