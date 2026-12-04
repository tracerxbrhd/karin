// SPDX-License-Identifier: GPL-3.0-or-later
//! Fresh playback admission layered over a separately selected cache policy.
use super::*;

const QUEUED_WRITE_LIMIT: Duration = Duration::from_secs(30 * 60);
const WRITE_LIMIT: Duration = Duration::from_secs(30);

/// Production coordinator. A delegate can provide an independently licensed
/// admission or a private HTTP candidate; the latter still needs actual response
/// policy before publication and current offer + HTTP freshness or strict
/// representation validation before a hit. These are separate from permission.
pub struct OnlineStreamAuthority {
    permission: Arc<dyn StorageAuthority>,
    state: Mutex<OnlineState>,
}
#[derive(Default)]
struct OnlineState {
    revision: u64,
    sequence: u64,
    pending: Option<(ResourceIdentity, bool)>,
    current: Option<(StorageGrant, StorageGrant)>, // presented admission, delegate grant
    writes: BTreeMap<u64, RegisteredWrite>,
    consumed_write: Option<StorageGrant>,
}

#[derive(Clone, Copy)]
struct RegisteredWrite {
    presented: StorageGrant,
    permission: StorageGrant,
    deadline: Instant,
    active: bool,
    explicit: bool,
    revoked: bool,
    has_newer_attempt: bool,
}

fn same_grant(left: &StorageGrant, right: &StorageGrant) -> bool {
    left.identity == right.identity
        && left.revision == right.revision
        && left.content == right.content
        && left.basis == right.basis
}

fn same_context(left: &ResourceIdentity, right: &ResourceIdentity) -> bool {
    left.account == right.account
        && left.namespace == right.namespace
        && left.admission == right.admission
}

impl OnlineState {
    fn next_revision(&mut self) -> Result<u64> {
        self.revision = self.revision.checked_add(1).ok_or(CacheError::Limit)?;
        Ok(self.revision)
    }

    fn register_write(
        &mut self,
        presented: StorageGrant,
        permission: StorageGrant,
        explicit: bool,
    ) -> Result<()> {
        let now = Instant::now();
        self.writes
            .retain(|_, registered| registered.deadline > now);
        if self.writes.len() >= MAX_REQUESTS {
            return Err(CacheError::Limit);
        }
        let deadline = now
            .checked_add(QUEUED_WRITE_LIMIT)
            .ok_or(CacheError::Limit)?;
        self.mark_new_attempt(presented.identity, presented.revision);
        let has_newer_attempt = self.writes.iter().any(|(revision, write)| {
            *revision > presented.revision && write.presented.identity == presented.identity
        });
        self.writes.insert(
            presented.revision,
            RegisteredWrite {
                presented,
                permission,
                deadline,
                active: false,
                explicit,
                revoked: false,
                has_newer_attempt,
            },
        );
        Ok(())
    }

    fn mark_new_attempt(&mut self, identity: ResourceIdentity, revision: u64) {
        for (_, write) in self.writes.range_mut(..revision) {
            if write.presented.identity == identity {
                write.has_newer_attempt = true;
            }
        }
    }
}

impl Default for OnlineStreamAuthority {
    fn default() -> Self {
        Self::with_storage_permission(Arc::new(MissingStorageContract))
    }
}
impl OnlineStreamAuthority {
    /// Select a local cache policy independently from playback access. A private
    /// HTTP candidate still requires actual response and representation checks;
    /// an independent license policy retains its own rights constraints.
    pub fn with_storage_permission(permission: Arc<dyn StorageAuthority>) -> Self {
        Self {
            permission,
            state: Mutex::new(OnlineState::default()),
        }
    }

    fn registered_write(
        &self,
        candidate: &StorageGrant,
        allow_queued: bool,
    ) -> Result<RegisteredWrite> {
        let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        let registered = state
            .writes
            .get(&candidate.revision)
            .filter(|registered| {
                !registered.revoked && same_grant(&registered.presented, candidate)
            })
            .copied()
            .ok_or(CacheError::Revoked)?;
        if registered.deadline <= Instant::now() {
            state.writes.remove(&candidate.revision);
            if state
                .current
                .is_some_and(|(current, _)| same_grant(&current, candidate))
            {
                state.consumed_write = Some(*candidate);
            }
            return Err(CacheError::Expired);
        }
        if !registered.active
            && !allow_queued
            && !registered.explicit
            && !state
                .current
                .is_some_and(|(current, _)| same_grant(&current, candidate))
        {
            return Err(CacheError::Revoked);
        }
        Ok(registered)
    }
}
impl StorageAuthority for OnlineStreamAuthority {
    fn authorize_offline(&self, identity: &ResourceIdentity) -> Result<StorageGrant> {
        self.permission.authorize_offline(identity)
    }

    fn check_offline(&self, grant: &StorageGrant) -> Result<()> {
        self.permission.check_offline(grant)
    }

    fn register_explicit_write(&self, identity: &ResourceIdentity) -> Result<StorageGrant> {
        let permission = self.permission.authorize(identity)?;
        if permission.identity != *identity {
            return Err(CacheError::Cancelled);
        }
        self.permission.check(&permission)?;
        let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        let presented = StorageGrant {
            identity: *identity,
            revision: state.next_revision()?,
            content: permission.content,
            basis: permission.basis,
        };
        state.register_write(presented, permission, true)?;
        Ok(presented)
    }

    fn private_http(&self) -> bool {
        self.permission.private_http()
    }
    fn begin_online(&self, identity: ResourceIdentity) -> Result<OnlineCheck> {
        let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        // A new playback retires old hit admissions. Independently registered
        // selected-resource writes remain bounded in this same account/lease;
        // their worker can activate them without making old hits playable.
        let now = Instant::now();
        state.writes.retain(|_, registered| {
            registered.deadline > now && same_context(&registered.presented.identity, &identity)
        });
        state.current = None;
        state.pending = None;
        state.consumed_write = None;
        let sequence = state.next_revision()?;
        state.mark_new_attempt(identity, sequence);
        state.sequence = sequence;
        state.pending = Some((identity, false));
        Ok(OnlineCheck {
            identity,
            sequence: state.sequence,
        })
    }
    fn prepare_online(&self, check: OnlineCheck) -> Result<VerifiedOnline> {
        {
            let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
            if state.sequence != check.sequence || state.pending != Some((check.identity, false)) {
                return Err(CacheError::Cancelled);
            }
            state.pending = Some((check.identity, true));
        }
        // Slow permission checks never hold a mutex needed by GTK fencing.
        let permission = self.permission.authorize(&check.identity)?;
        if permission.identity != check.identity {
            return Err(CacheError::Cancelled);
        }
        self.permission.check(&permission)?;
        Ok(VerifiedOnline { check, permission })
    }
    fn check_storage_prepared(&self, prepared: &VerifiedOnline) -> Result<()> {
        self.permission.check(&prepared.permission)?;
        let state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        if state.sequence == prepared.check.sequence
            && state.pending == Some((prepared.check.identity, true))
        {
            Ok(())
        } else {
            Err(CacheError::Cancelled)
        }
    }
    fn commit_online(&self, prepared: VerifiedOnline) -> Result<()> {
        let VerifiedOnline { check, permission } = prepared;
        self.permission.check(&permission)?; // memory-only revocation lease
        let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        if state.sequence != check.sequence || state.pending != Some((check.identity, true)) {
            return Err(CacheError::Cancelled);
        }
        state.pending = None;
        state.current = Some((
            StorageGrant {
                identity: check.identity,
                revision: check.sequence,
                content: permission.content,
                basis: permission.basis,
            },
            permission,
        ));
        Ok(())
    }
    fn authorize(&self, identity: &ResourceIdentity) -> Result<StorageGrant> {
        let (presented, permission) = {
            let state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
            state
                .current
                .filter(|(grant, _)| grant.identity == *identity)
                .ok_or(CacheError::NoGrant)?
        };
        self.permission.check(&permission)?;
        self.check(&presented)?;
        Ok(presented)
    }
    fn check(&self, grant: &StorageGrant) -> Result<()> {
        let permission = {
            let state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
            state
                .current
                .filter(|(current, _)| {
                    current.identity == grant.identity
                        && current.revision == grant.revision
                        && current.content == grant.content
                        && current.basis == grant.basis
                })
                .map(|(_, permission)| permission)
                .ok_or(CacheError::Revoked)?
        };
        self.permission.check(&permission)?;
        let state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        if state.current.is_some_and(|(current, _)| {
            current.identity == grant.identity
                && current.revision == grant.revision
                && current.content == grant.content
                && current.basis == grant.basis
        }) {
            Ok(())
        } else {
            Err(CacheError::Revoked)
        }
    }

    fn retain_write(&self, grant: &StorageGrant) -> Result<()> {
        // Registration is possible only while this exact fresh playback
        // admission is current. The copied delegate is rechecked independently
        // at every later write/publication checkpoint.
        self.check(grant)?;
        let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        let permission = state
            .current
            .filter(|(current, _)| same_grant(current, grant))
            .map(|(_, permission)| permission)
            .ok_or(CacheError::Revoked)?;
        if state
            .consumed_write
            .is_some_and(|consumed| same_grant(&consumed, grant))
        {
            return Err(CacheError::Revoked);
        }
        let now = Instant::now();
        if let Some(prior) = state.writes.get(&grant.revision) {
            if prior.deadline <= now {
                state.writes.remove(&grant.revision);
                state.consumed_write = Some(*grant);
                return Err(CacheError::Expired);
            }
            return Err(CacheError::Duplicate);
        }
        state.register_write(*grant, permission, false)
    }

    fn check_write(&self, grant: &StorageGrant) -> Result<()> {
        let registered = self.registered_write(grant, false)?;
        self.permission.check(&registered.permission)?;
        self.registered_write(grant, false).map(|_| ())
    }

    fn activate_write(&self, grant: &StorageGrant) -> Result<()> {
        // Start one queued selected-resource write on its bounded worker. A
        // later playback may own `current`; only the registered operation and
        // its delegate matter here. Activation is finite and nonrenewable.
        let registered = self.registered_write(grant, true)?;
        self.permission.check(&registered.permission)?;
        let mut state = self.state.lock().map_err(|_| CacheError::Unavailable)?;
        let registered = state
            .writes
            .get_mut(&grant.revision)
            .filter(|registered| !registered.revoked && same_grant(&registered.presented, grant))
            .ok_or(CacheError::Revoked)?;
        let now = Instant::now();
        if registered.deadline <= now {
            return Err(CacheError::Expired);
        }
        if !registered.active {
            registered.deadline = registered
                .deadline
                .min(now.checked_add(WRITE_LIMIT).ok_or(CacheError::Limit)?);
            registered.active = true;
        }
        Ok(())
    }

    fn release_write(&self, grant: &StorageGrant) {
        if let Ok(mut state) = self.state.lock() {
            if state
                .writes
                .get(&grant.revision)
                .is_some_and(|registered| same_grant(&registered.presented, grant))
            {
                state.writes.remove(&grant.revision);
            }
            if state
                .current
                .is_some_and(|(current, _)| same_grant(&current, grant))
            {
                // A request is a one-use operation. Releasing it cannot renew
                // its finite lifetime without another fresh online attempt.
                state.consumed_write = Some(*grant);
            }
        }
    }

    fn revoke_writes(&self, identity: &ResourceIdentity, sequence: u64) -> bool {
        if let Ok(mut state) = self.state.lock() {
            // An active transfer remains scoped to its selected resource even
            // when an unrelated track is now playing. A newer attempt for the
            // same resource supersedes retirement even once it has finished.
            let foreground_revision = state.sequence;
            let newer_playback = foreground_revision > sequence
                && (state
                    .pending
                    .is_some_and(|(pending, _)| pending == *identity)
                    || state
                        .current
                        .is_some_and(|(current, _)| current.identity == *identity));
            if let Some(write) = state.writes.get_mut(&sequence)
                && write.presented.identity == *identity
                && (write.explicit || (foreground_revision != sequence && write.active))
            {
                if newer_playback || write.has_newer_attempt {
                    if write.explicit {
                        write.revoked = true;
                    }
                    return false;
                }
                write.revoked = true;
                state.writes.retain(|revision, registered| {
                    *revision == sequence || registered.presented.identity != *identity
                });
                return true;
            }
            if state.sequence != sequence
                || !(state
                    .pending
                    .is_some_and(|(pending, _)| pending == *identity)
                    || state.current.is_some_and(|(current, _)| {
                        current.identity == *identity && current.revision == sequence
                    }))
            {
                return false;
            }
            state
                .writes
                .retain(|_, registered| registered.presented.identity != *identity);
            if let Some((current, _)) = state.current
                && current.identity == *identity
            {
                state.consumed_write = Some(current);
            }
            return true;
        }
        false
    }

    fn revoke_playback(&self, identity: &ResourceIdentity) {
        if let Ok(mut state) = self.state.lock() {
            state
                .writes
                .retain(|_, registered| registered.presented.identity != *identity);
            if state
                .current
                .is_some_and(|(current, _)| current.identity == *identity)
            {
                state.current = None;
            }
            if state
                .pending
                .is_some_and(|(pending, _)| pending == *identity)
            {
                state.pending = None;
            }
        }
    }
}

#[cfg(test)]
mod tests;
