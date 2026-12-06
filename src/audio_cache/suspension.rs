// SPDX-License-Identifier: GPL-3.0-or-later
//! Durably fence private HTTP reuse before a request can revoke access.

use super::*;
use kore::cache_policy::fence::{NetworkDisposition, owns_recovery};
use std::os::unix::fs::MetadataExt;

pub(super) struct ActiveNetwork {
    serial: u64,
    lifetime: Arc<()>,
    users: usize,
    denied: Arc<AtomicBool>,
    retain_fence: bool,
    publication: Option<(u64, u64)>,
    sidecar: Option<SavedSidecar>,
}

impl ActiveNetwork {
    fn disposition(&self, current: bool, retiring_record: bool) -> NetworkDisposition {
        NetworkDisposition::classify(
            current,
            self.denied.load(Ordering::Acquire),
            self.retain_fence || retiring_record,
        )
    }

    fn live_disposition(&self, state: &State) -> NetworkDisposition {
        self.disposition(Arc::ptr_eq(&self.lifetime, &state.network_lifetime), false)
    }
}

impl State {
    pub(super) fn retire_network_lifetime(&mut self) {
        self.network_lifetime = Arc::new(());
        self.network_checks.retain(|_, active| active.users != 0);
    }

    fn can_settle_network(&self, active: &ActiveNetwork) -> bool {
        owns_recovery(
            Arc::ptr_eq(&active.lifetime, &self.network_lifetime),
            self.clearing,
            matches!(self.retirement, diagnostic::Cause::Shutdown),
        )
    }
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
    lifetime: Arc<()>,
    track: ResourceKey,
}

impl NetworkFence {
    pub(crate) fn new(cache: AudioCache, lease: &Lease, track: ResourceKey) -> Result<Self> {
        let (lease, lifetime) = {
            let state = cache.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            let lease = cache.current_refusal_lease(lease, &state)?;
            (lease, state.network_lifetime.clone())
        };
        Ok(Self {
            cache,
            lease,
            lifetime,
            track,
        })
    }

    pub(crate) fn begin(&self) -> Result<Option<NetworkGuard>> {
        let lease = {
            let state = self
                .cache
                .0
                .state
                .lock()
                .map_err(|_| CacheError::Unavailable)?;
            if !Arc::ptr_eq(&self.lifetime, &state.network_lifetime) {
                return Err(CacheError::Cancelled);
            }
            self.cache.current_refusal_lease(&self.lease, &state)?
        };
        self.cache.begin_network(&lease, self.track)
    }
}

/// A worker-owned guard. Dropping it releases temporary admission state after
/// the last request. A crash leaves the on-disk refusal marker intact.
pub(crate) struct NetworkGuard {
    cache: AudioCache,
    identity: ResourceIdentity,
    serial: u64,
    denied: Arc<AtomicBool>,
}

impl NetworkGuard {
    pub(crate) fn deny(&self) {
        self.denied.store(true, Ordering::Release);
    }

    pub(super) fn prohibit_reuse(&self) {
        if let Ok(mut state) = self.cache.0.state.lock()
            && let Some(active) = state.network_checks.get_mut(&self.identity.key())
            && active.serial == self.serial
        {
            active.retain_fence = true;
        }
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

    fn current_refusal_lease(&self, lease: &Lease, state: &State) -> Result<Lease> {
        // A protected save can finish while the source waits on either worker.
        // Refresh only the refusal guard's budget epoch. The original owner,
        // account and audio-cache generation still govern admission.
        let mut lease = lease.clone();
        lease.budget_generation = self
            .0
            .shared
            .as_ref()
            .map_or(0, |budget| budget.generation());
        self.lease_scope_current_locked(&lease, state)?;
        Ok(lease)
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
        let io = self.network_io()?;
        self.settle_idle_network_checks();
        let (serial, denied, first) = {
            let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            self.lease_scope_current_locked(lease, &state)?;
            let lifetime = state.network_lifetime.clone();
            if let Some(active) = state.network_checks.get_mut(&key) {
                if !Arc::ptr_eq(&active.lifetime, &lifetime) {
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
                        lifetime,
                        users: 1,
                        denied: denied.clone(),
                        retain_fence: false,
                        publication: None,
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

        let guard = NetworkGuard {
            cache: self.clone(),
            identity,
            serial,
            denied,
        };
        // Settings can change during the durable step. A stale request must
        // stay off the network, but the worker still owns its clean fence.
        let current = {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            self.lease_scope_current_locked(lease, &state)
        };
        drop(io);
        current?;
        Ok(Some(guard))
    }

    fn finish_network(&self, guard: &NetworkGuard) {
        let key = guard.identity.key();
        {
            let Ok(mut state) = self.0.state.lock() else {
                return;
            };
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
            let active = &state.network_checks[&key];
            let disposition = active.disposition(
                state.can_settle_network(active),
                state.offline_retiring.contains_key(&key),
            );
            match disposition {
                NetworkDisposition::Retired => {
                    state.network_checks.remove(&key);
                    return;
                }
                NetworkDisposition::Refused => {
                    state.offline_readers.remove(&key);
                    self.0.authority.revoke_playback(&guard.identity);
                    state.network_checks.remove(&key);
                    return;
                }
                NetworkDisposition::Held => {
                    state.offline_readers.remove(&key);
                    state.network_checks.remove(&key);
                    return;
                }
                NetworkDisposition::Temporary => {}
            }
        }

        // Release both cache gates between retries. A clean idle check remains
        // available to the next network or trim worker if the deadline expires.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let result = self.io().and_then(|_io| self.settle_network_check(key));
            if !matches!(result, Err(CacheError::Busy | CacheError::Cancelled))
                || Instant::now() >= deadline
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Call with the audio cache I/O gate held.
    pub(super) fn settle_idle_network_checks(&self) {
        let keys = match self.0.state.lock() {
            Ok(state) => state
                .network_checks
                .iter()
                .filter_map(|(key, active)| (active.users == 0).then_some(*key))
                .collect::<Vec<_>>(),
            Err(_) => return,
        };
        for key in keys {
            let _ = self.settle_network_check(key);
        }
    }

    fn settle_network_check(&self, key: Key) -> Result<()> {
        let active = {
            let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            if state
                .network_checks
                .get(&key)
                .is_none_or(|active| active.users != 0)
            {
                return Ok(());
            }
            let active = state.network_checks.remove(&key).unwrap();
            if active.retain_fence
                || !state.can_settle_network(&active)
                || state.offline_retiring.contains_key(&key)
            {
                return Ok(());
            }
            active
        };
        let result = self.resume_record(key, &active);
        if matches!(result, Err(CacheError::Busy | CacheError::Cancelled))
            && let Ok(mut state) = self.0.state.lock()
            && active.disposition(
                state.can_settle_network(&active),
                state.offline_retiring.contains_key(&key),
            ) == NetworkDisposition::Temporary
        {
            state.network_checks.insert(key, active);
            return result;
        }
        Ok(())
    }

    fn resume_record(&self, key: Key, active: &ActiveNetwork) -> Result<()> {
        let current = || {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            if active.disposition(
                state.can_settle_network(active),
                state.offline_retiring.contains_key(&key),
            ) != NetworkDisposition::Temporary
            {
                return Err(CacheError::Cancelled);
            }
            Ok(())
        };
        current()?;
        let path = self.path(key);
        if record_absent(&path)? {
            return Ok(());
        }
        let header = open_private(&path.join("header"))?;
        if let Some(sidecar) = &active.sidecar {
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
                            .reserve_sidecar_restore(&path, size)
                            .map_err(budget_error)
                            .and_then(|ticket| ticket.ok_or(CacheError::Busy))
                    })
                    .transpose()?;
                let standalone_used = if reservation.is_none() {
                    Some(self.scan()?.iter().try_fold(size, |used, entry| {
                        used.checked_add(entry.bytes).ok_or(CacheError::Limit)
                    })?)
                } else {
                    None
                };
                let within_quota = || {
                    if standalone_used
                        .is_some_and(|used| used > self.0.budget.load(Ordering::Acquire))
                    {
                        return Err(CacheError::Limit);
                    }
                    Ok(())
                };
                within_quota()?;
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
                    current()?;
                    within_quota()?;
                    if let Some(reservation) = &reservation
                        && !reservation.try_validate(size).map_err(budget_error)?
                    {
                        return Err(CacheError::Busy);
                    }
                    fs::rename(&staged, path.join("http")).map_err(|_| CacheError::Unavailable)?;
                    sync_dir(&path)
                })();
                let _ = remove_record(&stage);
                result?;
            }
        }
        if marker_matches(&header, &marker(active.serial, self.0.admission_nonce))? {
            current()?;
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
                .map(|active| (active.serial, active.live_disposition(&state)))
        };
        match active {
            Some((_, NetworkDisposition::Retired)) => Err(CacheError::Cancelled),
            Some((_, NetworkDisposition::Refused | NetworkDisposition::Held)) => {
                Err(CacheError::Revoked)
            }
            Some((serial, NetworkDisposition::Temporary)) => {
                suspend(stage, &marker(serial, self.0.admission_nonce))
            }
            None => Ok(None),
        }
    }

    pub(super) fn published_suspension(
        &self,
        key: Key,
        lease: &Lease,
        sidecar: Option<SavedSidecar>,
    ) {
        if let Ok(mut state) = self.0.state.lock()
            && let Some(active) = state.network_checks.get_mut(&key)
        {
            active.sidecar = sidecar;
            active.publication = Some((lease.generation, lease.budget_generation));
        }
    }

    pub(super) fn owned_temporary_marker(&self, key: Key, path: &Path) -> Result<bool> {
        let serial = {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            state
                .network_checks
                .get(&key)
                .filter(|active| active.live_disposition(&state) == NetworkDisposition::Temporary)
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
                .filter(|active| active.live_disposition(&state) == NetworkDisposition::Temporary)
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
            !active.live_disposition(state).admits_publication(
                active.publication,
                lease.generation,
                lease.budget_generation,
            )
        })
    }

    pub(super) fn retain_network_fence(state: &mut State, key: Key) {
        if let Some(active) = state.network_checks.get_mut(&key) {
            active.retain_fence = true;
        }
    }
}
