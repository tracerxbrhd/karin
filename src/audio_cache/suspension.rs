// SPDX-License-Identifier: GPL-3.0-or-later
//! Durably fence private HTTP reuse before a request can revoke access.

use super::*;
use std::os::unix::fs::MetadataExt;

pub(super) struct ActiveNetwork {
    serial: u64,
    generation: u64,
    budget_generation: u64,
    users: usize,
    denied: Arc<AtomicBool>,
    retain_fence: bool,
    published: bool,
    sidecar: Option<SavedSidecar>,
}

pub(super) struct SavedSidecar {
    inode: (u64, u64),
    bytes: Vec<u8>,
}

/// Captures the account and exact resource without starting an operation.
/// Remote playback creates its guard on the pipeline worker, not on GTK.
#[derive(Clone)]
pub(crate) struct NetworkFence {
    cache: AudioCache,
    lease: Lease,
    track: ResourceKey,
}

impl NetworkFence {
    pub(crate) fn new(cache: AudioCache, lease: Lease, track: ResourceKey) -> Self {
        Self {
            cache,
            lease,
            track,
        }
    }

    pub(crate) fn begin(&self) -> Result<Option<NetworkGuard>> {
        self.cache.begin_network(&self.lease, self.track)
    }
}

/// A worker-owned guard. Dropping it releases temporary admission state after
/// the last request. A crash leaves the on-disk refusal marker intact.
pub(crate) struct NetworkGuard {
    cache: AudioCache,
    lease: Lease,
    identity: ResourceIdentity,
    serial: u64,
    denied: Arc<AtomicBool>,
}

impl NetworkGuard {
    pub(crate) fn deny(&self) {
        self.denied.store(true, Ordering::Release);
    }

    pub(crate) fn denial_signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.denied)
    }
}

impl Drop for NetworkGuard {
    fn drop(&mut self) {
        self.cache.finish_network(self);
    }
}

fn marker(serial: u64, nonce: [u8; 32]) -> [u8; 40] {
    let mut bytes = [0; 40];
    bytes[..32].copy_from_slice(&nonce);
    bytes[32..].copy_from_slice(&serial.to_be_bytes());
    bytes
}

/// The refusal attribute is interpreted as opaque by 1.0.0. Only this process
/// knows the marker it owns, so a dirty restart cannot undo an uncertain check.
pub(super) fn marker_matches(file: &File, marker: &[u8; 40]) -> Result<bool> {
    let mut value = [0; 40];
    match rustix::fs::fgetxattr(file, super::offline::REFUSED, &mut value[..]) {
        Ok(length) => Ok(length == value.len() && value == *marker),
        Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP | rustix::io::Errno::RANGE) => {
            Ok(false)
        }
        Err(_) => Err(CacheError::Unavailable),
    }
}

fn suspend(path: &Path, marker: &[u8; 40]) -> Result<Option<SavedSidecar>> {
    let header = open_private(&path.join("header"))?;
    if super::offline::persisted_refusal(path)? {
        // Keep a previous refusal, including a marker from a crashed process.
        header.sync_all().map_err(|_| CacheError::Unavailable)?;
        return Ok(None);
    }
    if rustix::fs::fsetxattr(
        &header,
        super::offline::REFUSED,
        marker,
        rustix::fs::XattrFlags::CREATE,
    )
    .is_ok()
        && header.sync_all().is_ok()
    {
        return Ok(None);
    }

    withdraw_http_policy(path, &header)
}

fn withdraw_http_policy(path: &Path, header: &File) -> Result<Option<SavedSidecar>> {
    // Some admissible filesystems lack user xattrs. BASE also excludes a
    // private HTTP record without its canonical sidecar. Retain the bounded
    // policy in memory so an ordinary completed request can restore it.
    let bytes = read_http_record(path)?
        .map(|record| record.encode().map_err(|_| CacheError::InvalidInput))
        .transpose()?;
    let Some(bytes) = bytes else {
        sync_dir(path)?;
        return Ok(None);
    };
    let metadata = header.metadata().map_err(|_| CacheError::Unavailable)?;
    fs::remove_file(path.join("http")).map_err(|_| CacheError::Unavailable)?;
    sync_dir(path)?;
    Ok(Some(SavedSidecar {
        inode: (metadata.dev(), metadata.ino()),
        bytes,
    }))
}

impl AudioCache {
    #[cfg(test)]
    pub(super) fn exercise_sidecar_fallback(&self, guard: &NetworkGuard) {
        let _io = self.io().unwrap();
        let key = guard.identity.key();
        let path = self.path(key);
        let header = open_private(&path.join("header")).unwrap();
        let sidecar = withdraw_http_policy(&path, &header).unwrap();
        rustix::fs::fremovexattr(&header, super::offline::REFUSED).unwrap();
        header.sync_all().unwrap();
        self.0
            .state
            .lock()
            .unwrap()
            .network_checks
            .get_mut(&key)
            .unwrap()
            .sidecar = sidecar;
    }

    fn network_io(&self) -> Result<IoGuard<'_>> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.io() {
                Err(CacheError::Busy) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => return result,
            }
        }
    }

    pub(crate) fn begin_network(
        &self,
        lease: &Lease,
        track: ResourceKey,
    ) -> Result<Option<NetworkGuard>> {
        if !self.0.authority.private_http() {
            return Ok(None);
        }
        let identity = self.identity(lease, track)?;
        let key = identity.key();
        let _io = self.network_io()?;
        let (serial, denied, first) = {
            let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            self.lease_scope_current_locked(lease, &state)?;
            if let Some(active) = state.network_checks.get_mut(&key) {
                if (active.generation, active.budget_generation)
                    != (lease.generation, lease.budget_generation)
                {
                    return Err(CacheError::Busy);
                }
                active.users = active.users.checked_add(1).ok_or(CacheError::Limit)?;
                (active.serial, active.denied.clone(), false)
            } else {
                if state.network_checks.len() >= MAX_REQUESTS {
                    return Err(CacheError::Limit);
                }
                state.offline_revision = state
                    .offline_revision
                    .checked_add(1)
                    .ok_or(CacheError::Limit)?;
                let serial = state.offline_revision;
                let denied = Arc::new(AtomicBool::new(false));
                state.offline_readers.remove(&key);
                state.network_checks.insert(
                    key,
                    ActiveNetwork {
                        serial,
                        generation: lease.generation,
                        budget_generation: lease.budget_generation,
                        users: 1,
                        denied: denied.clone(),
                        retain_fence: false,
                        published: false,
                        sidecar: None,
                    },
                );
                (serial, denied, true)
            }
        };

        if first {
            let protected = (|| {
                let path = self.path(key);
                if record_absent(&path)? {
                    sync_dir(&self.0.sandbox.path)?;
                    return Ok(None);
                }
                private_dir(&path)?;
                suspend(&path, &marker(serial, self.0.admission_nonce))
            })();
            let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            if let Err(error) = self.lease_scope_current_locked(lease, &state) {
                state.network_checks.remove(&key);
                return Err(error);
            }
            match protected {
                Ok(sidecar) => {
                    state
                        .network_checks
                        .get_mut(&key)
                        .ok_or(CacheError::Cancelled)?
                        .sidecar = sidecar;
                }
                Err(error) => {
                    state.network_checks.remove(&key);
                    return Err(error);
                }
            }
        }

        Ok(Some(NetworkGuard {
            cache: self.clone(),
            lease: lease.clone(),
            identity,
            serial,
            denied,
        }))
    }

    fn finish_network(&self, guard: &NetworkGuard) {
        let key = guard.identity.key();
        let disk = self.network_io();
        let active = {
            let Ok(mut state) = self.0.state.lock() else {
                return;
            };
            let current = self.lease_can_retire_network(&guard.lease, &state);
            let Some(active) = state.network_checks.get_mut(&key) else {
                return;
            };
            if active.serial != guard.serial {
                return;
            }
            active.users -= 1;
            if active.users != 0 {
                return;
            }
            let active = state.network_checks.remove(&key).unwrap();
            if !current {
                return;
            }
            if active.denied.load(Ordering::Acquire) {
                state.offline_readers.remove(&key);
                self.0.authority.revoke_playback(&guard.identity);
                return;
            }
            if active.retain_fence || state.offline_retiring.contains_key(&key) {
                state.offline_readers.remove(&key);
                return;
            }
            active
        };

        if let Ok(_io) = disk {
            let _ = self.resume_record(&guard.lease, key, active);
        }
    }

    fn lease_can_retire_network(&self, lease: &Lease, state: &State) -> bool {
        if self.lease_same_scope_locked(lease, state).is_err() {
            return false;
        }
        if state.clearing {
            matches!(state.retirement, diagnostic::Cause::Shutdown)
                && lease.generation.checked_add(1) == Some(state.generation)
        } else {
            lease.generation == state.generation
        }
    }

    fn resume_record(&self, lease: &Lease, key: Key, active: ActiveNetwork) -> Result<()> {
        let path = self.path(key);
        if record_absent(&path)? {
            return Ok(());
        }
        let header = open_private(&path.join("header"))?;
        if let Some(sidecar) = active.sidecar {
            let metadata = header.metadata().map_err(|_| CacheError::Unavailable)?;
            if (metadata.dev(), metadata.ino()) == sidecar.inode
                && record_absent(&path.join("http"))?
            {
                let size = sidecar.bytes.len() as u64;
                let reservation = self
                    .0
                    .shared
                    .as_ref()
                    .map(|budget| {
                        budget
                            .reserve_update(crate::cache_budget::Category::Audio, &path, size)
                            .map_err(budget_error)
                    })
                    .transpose()?;
                if reservation.is_none() {
                    let used = self.scan()?.iter().try_fold(size, |used, entry| {
                        used.checked_add(entry.bytes).ok_or(CacheError::Limit)
                    })?;
                    if used > self.0.budget.load(Ordering::Acquire) {
                        return Err(CacheError::Limit);
                    }
                }
                // A failed or interrupted restore leaves the canonical name
                // missing. Never truncate a previously installed policy.
                let stage = self
                    .0
                    .sandbox
                    .path
                    .join(format!(".part-{}", random_name()?));
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&stage)
                    .map_err(|_| CacheError::Unavailable)?;
                let staged = stage.join("http");
                let result = (|| {
                    write_private(&staged, &sidecar.bytes)?;
                    sync_dir(&stage)?;
                    {
                        let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
                        if !self.lease_can_retire_network(lease, &state) {
                            return Err(CacheError::Cancelled);
                        }
                    }
                    if let Some(reservation) = &reservation {
                        reservation.validate(size).map_err(budget_error)?;
                    }
                    fs::rename(&staged, path.join("http")).map_err(|_| CacheError::Unavailable)?;
                    sync_dir(&path)
                })();
                let _ = remove_record(&stage);
                result?;
            }
        }
        if marker_matches(&header, &marker(active.serial, self.0.admission_nonce))? {
            rustix::fs::fremovexattr(&header, super::offline::REFUSED)
                .map_err(|_| CacheError::Unavailable)?;
            header.sync_all().map_err(|_| CacheError::Unavailable)?;
        }
        Ok(())
    }

    /// The caller holds the same I/O gate throughout publication. A new
    /// record must also be suspended before it replaces an earlier record.
    pub(super) fn suspend_publication(
        &self,
        key: Key,
        stage: &Path,
    ) -> Result<Option<SavedSidecar>> {
        let active = {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            state
                .network_checks
                .get(&key)
                .map(|active| (active.serial, active.denied.load(Ordering::Acquire)))
        };
        match active {
            Some((_, true)) => Err(CacheError::Revoked),
            Some((serial, false)) => suspend(stage, &marker(serial, self.0.admission_nonce)),
            None => Ok(None),
        }
    }

    pub(super) fn published_suspension(&self, key: Key, sidecar: Option<SavedSidecar>) {
        if let Ok(mut state) = self.0.state.lock()
            && let Some(active) = state.network_checks.get_mut(&key)
        {
            active.sidecar = sidecar;
            active.published = true;
        }
    }

    pub(super) fn owned_temporary_marker(&self, key: Key, path: &Path) -> Result<bool> {
        let serial = {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            state
                .network_checks
                .get(&key)
                .filter(|active| !active.denied.load(Ordering::Acquire) && !active.retain_fence)
                .map(|active| active.serial)
        };
        match serial {
            Some(serial) => marker_matches(
                &open_private(&path.join("header"))?,
                &marker(serial, self.0.admission_nonce),
            ),
            None => Ok(false),
        }
    }

    /// The caller holds the cache I/O gate. The withdrawn policy is useful
    /// only while its exact header inode and live guard still match.
    pub(super) fn read_suspended_http(
        &self,
        key: Key,
        path: &Path,
    ) -> Result<Option<http_policy::Metadata>> {
        let saved = {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            state
                .network_checks
                .get(&key)
                .filter(|active| !active.denied.load(Ordering::Acquire) && !active.retain_fence)
                .and_then(|active| {
                    active
                        .sidecar
                        .as_ref()
                        .map(|sidecar| (sidecar.inode, sidecar.bytes.clone()))
                })
        };
        let Some((inode, bytes)) = saved else {
            return Ok(None);
        };
        let header = open_private(&path.join("header"))?
            .metadata()
            .map_err(|_| CacheError::Unavailable)?;
        if (header.dev(), header.ino()) != inode {
            return Ok(None);
        }
        http_policy::Metadata::decode(&bytes)
            .map(Some)
            .map_err(|_| CacheError::InvalidInput)
    }

    pub(super) fn network_blocks_offline(state: &State, lease: &Lease, key: Key) -> bool {
        state.network_checks.get(&key).is_some_and(|active| {
            (active.generation, active.budget_generation)
                != (lease.generation, lease.budget_generation)
                || !active.published
                || active.denied.load(Ordering::Acquire)
                || active.retain_fence
        })
    }

    pub(super) fn retain_network_fence(state: &mut State, key: Key) {
        if let Some(active) = state.network_checks.get_mut(&key) {
            active.retain_fence = true;
        }
    }
}
