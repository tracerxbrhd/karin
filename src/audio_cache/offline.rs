// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline admission for an already authenticated, complete HTTP response.

use super::*;
use std::time::SystemTime;

pub(super) const REFUSED: &str = "user.karin.audio_refused.v1";

#[derive(Clone)]
pub(super) struct HttpRead {
    identity: ResourceIdentity,
    reader: Arc<()>,
    window: http_policy::OfflineWindow,
}

fn wall_now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| CacheError::NeedsOnline)
}

pub(super) fn persisted_refusal(path: &Path) -> Result<bool> {
    let header = open_private(&path.join("header"))?;
    match rustix::fs::fgetxattr(&header, REFUSED, &mut [0u8; 1]) {
        Ok(_) | Err(rustix::io::Errno::RANGE) => Ok(true),
        Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => Ok(false),
        Err(_) => Err(CacheError::Unavailable),
    }
}

impl AudioCache {
    pub(super) fn check_http_read(&self, lease: &Lease, admission: &HttpRead) -> Result<()> {
        let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
        self.lease_current_locked(lease, &state)?;
        if self.identity(lease, admission.identity.track)? != admission.identity
            || !state
                .offline_readers
                .get(&admission.identity.key())
                .is_some_and(|reader| reader.ptr_eq(&Arc::downgrade(&admission.reader)))
            || state
                .offline_retiring
                .contains_key(&admission.identity.key())
            || Self::network_blocks_offline(&state, lease, admission.identity.key())
        {
            return Err(CacheError::Revoked);
        }
        let now = wall_now()?;
        if now < admission.window.checked_unix {
            return Err(CacheError::NeedsOnline);
        }
        if now >= admission.window.expires_unix {
            return Err(CacheError::Expired);
        }
        Ok(())
    }

    pub(super) fn read_private_http(
        &self,
        lease: &Lease,
        track: ResourceKey,
        touch: bool,
    ) -> Result<Option<Hit>> {
        self.lease_current(lease)?;
        let identity = self.identity(lease, track)?;
        let key = identity.key();
        let reader = {
            let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            self.lease_current_locked(lease, &state)?;
            if state.offline_retiring.contains_key(&key)
                || Self::network_blocks_offline(&state, lease, key)
            {
                return Err(CacheError::Revoked);
            }
            state
                .offline_readers
                .retain(|_, reader| reader.strong_count() > 0);
            state
                .offline_readers
                .get(&key)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let reader = Arc::new(());
                    state.offline_readers.insert(key, Arc::downgrade(&reader));
                    reader
                })
        };
        let _io = self.io()?;
        let path = self.path(key);
        let metadata = match read_http_record(&path)? {
            Some(metadata) => Some(metadata),
            None => self.read_suspended_http(key, &path)?,
        };
        let Some(metadata) = metadata else {
            return Ok(None);
        };
        if persisted_refusal(&path)? && !self.owned_temporary_marker(key, &path)? {
            return Err(CacheError::Revoked);
        }
        let checked_at = Instant::now();
        let window = metadata
            .offline_window(wall_now()?)
            .map_err(|reason| match reason {
                http_policy::Reason::FreshnessExpired => CacheError::Expired,
                http_policy::Reason::Integrity => CacheError::InvalidInput,
                _ => CacheError::NeedsOnline,
            })?;
        let content = ContentClaim {
            sha256: metadata.sha256,
            bytes: metadata.bytes,
        };
        let Some(file) = read_record(&path, key, Some(identity.scope()), Some(content))? else {
            return Ok(None);
        };
        let admission = ReadAdmission::PrivateHttp(HttpRead {
            identity,
            reader,
            window,
        });
        let deadline = checked_at
            .checked_add(Duration::from_secs(
                window.expires_unix - window.checked_unix,
            ))
            .ok_or(CacheError::NeedsOnline)?;
        if Instant::now() >= deadline {
            return Err(CacheError::Expired);
        }
        self.check_read(lease, &admission)?;
        if touch {
            if let Some(budget) = &self.0.shared {
                let _ = budget.try_touch(&path);
            } else {
                let _ = self.touch(&path);
            }
        }
        Ok(Some(Hit {
            owner: Arc::downgrade(&self.0),
            lease: lease.clone(),
            admission,
            file: Arc::new(file),
            admission_deadline: Some(deadline),
        }))
    }

    fn begin_http_refusal(
        &self,
        state: &mut State,
        identity: ResourceIdentity,
    ) -> Option<HttpRefusal> {
        let key = identity.key();
        state.offline_revision = state.offline_revision.checked_add(1)?;
        let revision = state.offline_revision;
        state.offline_readers.remove(&key);
        Self::retain_network_fence(state, key);
        state.offline_retiring.insert(key, revision);
        Some(HttpRefusal {
            owner: Arc::downgrade(&self.0),
            key,
            revision,
        })
    }

    /// Call from a current foreground occurrence after a positive HTTP denial.
    /// This performs no filesystem or network work and returns its worker ticket.
    pub(crate) fn fence_playback_refusal(
        &self,
        lease: &Lease,
        track: ResourceKey,
    ) -> Option<HttpRefusal> {
        if !self.0.authority.private_http() {
            return None;
        }
        let mut state = self.0.state.lock().ok()?;
        self.lease_scope_current_locked(lease, &state).ok()?;
        let identity = self.identity(lease, track).ok()?;
        self.0.authority.revoke_playback(&identity);
        self.begin_http_refusal(&mut state, identity)
    }

    pub(super) fn retire_http_refusal(
        &self,
        lease: &Lease,
        identity: ResourceIdentity,
        sequence: u64,
    ) -> Result<()> {
        let ticket = {
            let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            self.lease_scope_current_locked(lease, &state)?;
            if self.identity(lease, identity.track)? != identity
                || !self.0.authority.revoke_writes(&identity, sequence)
                || !self.0.authority.private_http()
            {
                return Ok(());
            }
            self.begin_http_refusal(&mut state, identity)
                .ok_or(CacheError::Limit)?
        };
        self.retire_playback_refusal(ticket)
    }

    pub(crate) fn retire_playback_refusal(&self, ticket: HttpRefusal) -> Result<()> {
        if !ticket.owner.ptr_eq(&Arc::downgrade(&self.0)) {
            return Err(CacheError::Cancelled);
        }
        let current =
            |state: &State| state.offline_retiring.get(&ticket.key) == Some(&ticket.revision);
        let deadline = Instant::now() + Duration::from_secs(2);
        let write = loop {
            match self.io() {
                Ok(_io) => {
                    {
                        let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
                        if !current(&state) {
                            return Ok(());
                        }
                    }
                    let path = self.path(ticket.key);
                    match record_absent(&path) {
                        Ok(true) => break sync_dir(&self.0.sandbox.path),
                        Ok(false) => {}
                        Err(error) => break Err(error),
                    }
                    let marked = (|| {
                        let header = open_private(&path.join("header"))?;
                        rustix::fs::fsetxattr(
                            &header,
                            REFUSED,
                            b"1",
                            rustix::fs::XattrFlags::empty(),
                        )
                        .map_err(|_| CacheError::Unavailable)?;
                        header.sync_all().map_err(|_| CacheError::Unavailable)
                    })();
                    break marked.or_else(|_| {
                        remove_record(&path)?;
                        sync_dir(&self.0.sandbox.path)
                    });
                }
                Err(CacheError::Busy) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => break Err(error),
            }
        };
        let mut state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
        if current(&state) && write.is_ok() {
            state.offline_retiring.remove(&ticket.key);
        }
        // On failed durable retirement leave this exact resource fenced in
        // this process. Clear or verified replacement owns later recovery.
        write
    }

    pub(super) fn http_refusal_pending_or_logged(&self, key: Key, path: &Path) -> Result<bool> {
        let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
        if state.offline_retiring.contains_key(&key) {
            return Ok(true);
        }
        drop(state);
        Ok(persisted_refusal(path)? && !self.owned_temporary_marker(key, path)?)
    }

    /// The caller has received a positive, equivalent CDN representation
    /// after a new authenticated offer. A lightweight offer alone cannot
    /// clear an earlier refusal. Hold the same disk gate as refusal updates.
    pub(super) fn clear_http_refusal(
        &self,
        lease: &Lease,
        permit: StorageGrant,
        media: &File,
        stamp: &fs::Metadata,
    ) -> Result<()> {
        let _io = self.io()?;
        self.check(lease, permit)?;
        let key = permit.identity.key();
        let path = self.path(key);
        let file = open_private(&path.join("media.bin"))?;
        if !same_media_stamp(media, stamp)? || !same_media_stamp(&file, stamp)? {
            return Err(CacheError::Cancelled);
        }
        {
            let state = self.0.state.lock().map_err(|_| CacheError::Unavailable)?;
            if state.offline_retiring.contains_key(&key) || state.network_checks.contains_key(&key)
            {
                return Err(CacheError::Revoked);
            }
        }
        let header = open_private(&path.join("header"))?;
        match rustix::fs::fremovexattr(&header, REFUSED) {
            Ok(()) => header.sync_all().map_err(|_| CacheError::Unavailable),
            Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => Ok(()),
            Err(_) => Err(CacheError::Unavailable),
        }
    }
}
