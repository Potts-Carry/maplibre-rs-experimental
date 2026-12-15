//! Local `file://` whole-file and byte-range reader for native platforms.

use std::{
    collections::HashMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::io::source_client::{ByteRange, RangeOutOfBounds, SourceFetchError};

pub(super) fn load_local_file(
    local_files: &Mutex<HashMap<PathBuf, (Arc<std::fs::File>, u64)>>,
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
    local_files: &Mutex<HashMap<PathBuf, (Arc<std::fs::File>, u64)>>,
    url: &str,
    decoded: &Path,
) -> Result<(Arc<std::fs::File>, u64), SourceFetchError> {
    {
        let guard = crate::util::sync::lock_unpoisoned(local_files);
        if let Some(entry) = guard.get(decoded) {
            return Ok(entry.clone());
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
    guard.insert(decoded.to_path_buf(), (Arc::clone(&handle), size_u64));
    Ok((handle, size_u64))
}

fn read_local_range(
    local_files: &Mutex<HashMap<PathBuf, (Arc<std::fs::File>, u64)>>,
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
