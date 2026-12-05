// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-scoped catalogue projection of completed audio cache entries.

use super::*;
use crate::{
    cache::EntryKind,
    music::{
        Track,
        cache_codec::{self, MetadataRecord},
    },
};

const ATTRIBUTE: &str = "user.karin.track.v1";
pub(crate) const MAX_TRACK_METADATA: u64 = 64 * 1024;

pub(crate) struct StoredLibrary {
    pub(crate) tracks: Vec<Track>,
    pub(crate) has_legacy: bool,
}

pub(super) fn encode(request: &Request) -> Option<Vec<u8>> {
    let track = request.track.as_ref()?;
    if ResourceKey::track(&track.id).ok()? != request.permit.identity.track {
        return None;
    }
    let bytes =
        cache_codec::encode(EntryKind::Track, &MetadataRecord::Track(track.clone())).ok()?;
    (bytes.len() as u64 <= MAX_TRACK_METADATA).then_some(bytes)
}

pub(super) fn write(header: &Path, fingerprint: &[u8], description: Option<&[u8]>) -> Result<u64> {
    let mut file = new_file(header)?;
    file.write_all(fingerprint)
        .map_err(|_| CacheError::Unavailable)?;
    // Keep the original file/record shape, which allows older clients to
    // use, replace, trim and clear the completed media. Filesystems without
    // user attributes still store valid audio and use legacy catalog lookup.
    let bytes = match description {
        Some(value) => {
            match rustix::fs::fsetxattr(&file, ATTRIBUTE, value, rustix::fs::XattrFlags::CREATE) {
                Ok(()) => value.len() as u64,
                Err(rustix::io::Errno::NOTSUP | rustix::io::Errno::TOOBIG) => 0,
                Err(_) => return Err(CacheError::Unavailable),
            }
        }
        None => 0,
    };
    file.sync_all().map_err(|_| CacheError::Unavailable)?;
    Ok(bytes)
}

fn absent_attribute(error: rustix::io::Errno) -> bool {
    matches!(error, rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP)
}

fn attribute_size(file: &File) -> Result<usize> {
    match rustix::fs::fgetxattr_query(file, ATTRIBUTE) {
        Ok(size) => Ok(size),
        Err(error) if absent_attribute(error) => Ok(0),
        Err(_) => Err(CacheError::Unavailable),
    }
}

pub(crate) fn size(header: &Path) -> Result<u64> {
    let file = open_private(header)?;
    Ok(attribute_size(&file)? as u64)
}

fn owned_header(path: &Path, key: Key, account: Key) -> Option<File> {
    private_dir(path).ok()?;
    let mut file = open_private(&path.join("header")).ok()?;
    let mut header = [0; 72];
    file.read_exact(&mut header).ok()?;
    (&header[..8] == MAGIC && header[8..40] == key && header[40..72] == account).then_some(file)
}

fn description_bytes(
    mut query: impl FnMut() -> Result<usize>,
    mut read: impl FnMut(&mut [u8]) -> rustix::io::Result<usize>,
) -> Result<Option<Vec<u8>>> {
    for _ in 0..2 {
        let size = query()?;
        if size == 0 || size as u64 > MAX_TRACK_METADATA {
            return Ok(None);
        }
        let mut bytes = vec![0; size];
        match read(&mut bytes) {
            Ok(read) if read == size => return Ok(Some(bytes)),
            Ok(_) | Err(rustix::io::Errno::RANGE) => continue,
            Err(error) if absent_attribute(error) => return Ok(None),
            Err(_) => return Err(CacheError::Unavailable),
        }
    }
    Err(CacheError::Busy)
}

fn description(file: &File) -> Result<Option<Track>> {
    let bytes = description_bytes(
        || attribute_size(file),
        |bytes| rustix::fs::fgetxattr(file, ATTRIBUTE, bytes),
    )?;
    Ok(bytes.and_then(|bytes| {
        let MetadataRecord::Track(track) = cache_codec::decode(EntryKind::Track, &bytes).ok()?
        else {
            return None;
        };
        Some(track)
    }))
}

impl AudioCache {
    /// Worker-only, keyed metadata lookup. Callers independently admit the
    /// exact audio through the normal cache policy before using it for playback.
    pub(crate) fn stored_track_description(
        &self,
        lease: &Lease,
        resource: ResourceKey,
    ) -> Result<Option<Track>> {
        self.lease_current(lease)?;
        let key = self.identity(lease, resource)?.key();
        let track = owned_header(&self.path(key), key, lease.account)
            .and_then(|file| description(&file).ok().flatten())
            .filter(|track| ResourceKey::track(&track.id) == Ok(resource));
        self.lease_current(lease)?;
        Ok(track)
    }

    /// Worker-only. Bind each description back to the exact account/resource
    /// derived from the filename and require complete, verified local bytes.
    /// This reports presence without granting playback access or touching LRU.
    pub(crate) fn stored_track_metadata(&self, lease: &Lease) -> Result<StoredLibrary> {
        self.lease_current(lease)?;
        let mut tracks = Vec::new();
        let mut has_legacy = false;
        let entries = fs::read_dir(&self.0.sandbox.path).map_err(|_| CacheError::Unavailable)?;
        for (index, entry) in entries.enumerate() {
            if index > MAX_ENTRIES * 2 + MAX_REQUESTS {
                return Err(CacheError::Limit);
            }
            self.lease_current(lease)?;
            let entry = entry.map_err(|_| CacheError::Unavailable)?;
            let name = entry.file_name();
            let Some(name) = name
                .to_str()
                .filter(|name| name.len() == 64 && valid_hex(name))
            else {
                continue;
            };
            let path = entry.path();
            let key = decode_key(name)?;
            let Some(file) = owned_header(&path, key, lease.account) else {
                continue;
            };
            // Metadata is optional. Playback and presence independently
            // verify media; one unreadable description must not hide Downloads.
            let Ok(Some(track)) = description(&file) else {
                has_legacy = true;
                continue;
            };
            let resource = ResourceKey::track(&track.id)?;
            let identity = self.identity(lease, resource)?;
            if identity.key() != key {
                has_legacy = true;
                continue;
            }
            if self.presence(lease, &[resource])? == [presence::Presence::Stored] {
                tracks.push(track);
            }
        }
        self.lease_current(lease)?;
        Ok(StoredLibrary { tracks, has_legacy })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn track_attribute_retries_the_changed_length_and_preserves_bounds() {
        let reads = Cell::new(0);
        let value = description_bytes(
            || Ok(if reads.get() == 0 { 2 } else { 3 }),
            |out| {
                reads.set(reads.get() + 1);
                if reads.get() == 1 {
                    Err(rustix::io::Errno::RANGE)
                } else {
                    out.copy_from_slice(b"new");
                    Ok(3)
                }
            },
        )
        .unwrap();
        assert_eq!(value.as_deref(), Some(b"new".as_slice()));
        assert_eq!(reads.get(), 2);

        assert_eq!(
            description_bytes(|| Ok(MAX_TRACK_METADATA as usize + 1), |_| unreachable!()),
            Ok(None)
        );
        assert_eq!(description_bytes(|| Ok(0), |_| unreachable!()), Ok(None));
        assert_eq!(
            description_bytes(|| Ok(4), |_| Err(rustix::io::Errno::NODATA)),
            Ok(None)
        );
        assert_eq!(
            description_bytes(|| Ok(4), |_| Err(rustix::io::Errno::IO)),
            Err(CacheError::Unavailable)
        );
        assert_eq!(
            description_bytes(|| Ok(4), |_| Err(rustix::io::Errno::RANGE)),
            Err(CacheError::Busy)
        );
    }
}
