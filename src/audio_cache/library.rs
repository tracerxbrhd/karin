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
    let bytes = description
        .filter(|value| {
            rustix::fs::fsetxattr(&file, ATTRIBUTE, value, rustix::fs::XattrFlags::CREATE).is_ok()
        })
        .map_or(0, |value| value.len() as u64);
    file.sync_all().map_err(|_| CacheError::Unavailable)?;
    Ok(bytes)
}

fn attribute_size(file: &File) -> usize {
    rustix::fs::fgetxattr(file, ATTRIBUTE, &mut [0u8; 0]).unwrap_or(0)
}

pub(crate) fn size(header: &Path) -> u64 {
    open_private(header).map_or(0, |file| attribute_size(&file) as u64)
}

fn owned_header(path: &Path, key: Key, account: Key) -> Option<File> {
    private_dir(path).ok()?;
    let mut file = open_private(&path.join("header")).ok()?;
    let mut header = [0; 72];
    file.read_exact(&mut header).ok()?;
    (&header[..8] == MAGIC && header[8..40] == key && header[40..72] == account).then_some(file)
}

fn description(file: &File) -> Option<Track> {
    let size = attribute_size(file);
    if size == 0 || size as u64 > MAX_TRACK_METADATA {
        return None;
    }
    let mut bytes = vec![0; size];
    if rustix::fs::fgetxattr(file, ATTRIBUTE, bytes.as_mut_slice()).ok() != Some(size) {
        return None;
    }
    let MetadataRecord::Track(track) = cache_codec::decode(EntryKind::Track, &bytes).ok()? else {
        return None;
    };
    Some(track)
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
            .and_then(|file| description(&file))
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
            let Some(track) = description(&file) else {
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
