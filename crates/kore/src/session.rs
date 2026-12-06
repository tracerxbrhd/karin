// SPDX-License-Identifier: GPL-3.0-or-later
//! Zeroizing in-memory credentials for transport and protected session storage.
//!
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("The Music account identifier is invalid")]
pub struct InvalidAccountId;

/// Derived only after Music account validation, never from a display name or
/// a token. A hash avoids user identifiers in filenames; it is not encryption.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountScope([u8; 32]);
impl AccountScope {
    pub fn protected_identity(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn from_protected_identity(identity: [u8; 32]) -> Self {
        Self(identity)
    }

    pub fn audio_cache_key(&self) -> [u8; 32] {
        let mut context = b"Karin audio account namespace v2\0".to_vec();
        context.extend_from_slice(&self.0);
        hash_scope(&context)
    }
    pub fn from_account_id(value: &str) -> Result<Self, InvalidAccountId> {
        if value.is_empty()
            || value.len() > 128
            || !value.bytes().all(|b| b.is_ascii_digit())
            || !value.parse::<u64>().is_ok_and(|n| n > 0)
        {
            return Err(InvalidAccountId);
        }
        let mut context = b"Karin persistent metadata account v1\0".to_vec();
        let canonical = value
            .parse::<u64>()
            .map_err(|_| InvalidAccountId)?
            .to_string();
        context.extend_from_slice(canonical.as_bytes());
        Ok(Self(hash_scope(&context)))
    }
}
impl fmt::Debug for AccountScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountScope([redacted])")
    }
}

fn hash_scope(bytes: &[u8]) -> [u8; 32] {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .try_into()
        .expect("SHA256 length")
}

pub const MAX_ACCOUNT_NAME: usize = 512;

/// Cached identity bound to a credential inside the same protected record.
#[derive(Clone, PartialEq, Eq)]
pub struct SavedAccount {
    pub scope: AccountScope,
    display_name: String,
}

impl SavedAccount {
    // The v1 record stored the rendered placeholder alongside real names.
    pub const FALLBACK_RU: &str = "Аккаунт Яндекс Музыки";
    pub const FALLBACK_EN: &str = "Yandex Music Account";

    pub fn display_name<'a>(&'a self, fallback: &'a str) -> &'a str {
        match self.display_name.as_str() {
            Self::FALLBACK_RU | Self::FALLBACK_EN => fallback,
            name => name,
        }
    }

    /// The exact v1 credential field, including its legacy placeholder.
    pub fn stored_display_name(&self) -> &str {
        &self.display_name
    }

    /// Decode an already verified v1 field without changing its bytes.
    pub fn from_stored_name(scope: AccountScope, display_name: &str) -> Option<Self> {
        if display_name.len() > MAX_ACCOUNT_NAME
            || display_name.trim().is_empty()
            || display_name.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self {
            scope,
            display_name: display_name.to_owned(),
        })
    }

    pub fn new(scope: AccountScope, display_name: &str) -> Self {
        let display_name = display_name
            .chars()
            .filter(|character| !character.is_control())
            .take(MAX_ACCOUNT_NAME / 4)
            .collect::<String>();
        Self {
            scope,
            display_name: if display_name.trim().is_empty() {
                Self::FALLBACK_RU.into()
            } else {
                display_name
            },
        }
    }
}

/// A process-memory-only token. Never use its contents in UI, logs or diagnostics.
#[derive(Clone)]
pub struct AccessToken {
    value: Zeroizing<String>,
    expires_at: Option<Instant>,
    invalidated: Arc<AtomicBool>,
    saved_account: Option<SavedAccount>,
}

impl AccessToken {
    pub fn expose(&self) -> &str {
        &self.value
    }

    /// Unknown provider expiry is not an invented successful refresh lifecycle.
    /// The API still rejects expired/revoked credentials independently.
    pub fn is_expired(&self) -> bool {
        self.is_invalidated() || self.lifetime_elapsed()
    }

    pub fn lifetime_elapsed(&self) -> bool {
        self.expires_at.is_some_and(|end| Instant::now() >= end)
    }

    pub fn is_invalidated(&self) -> bool {
        self.invalidated.load(Ordering::Acquire)
    }

    pub fn same_lifecycle(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.invalidated, &other.invalidated)
    }

    pub fn remaining_lifetime(&self) -> Option<std::time::Duration> {
        self.expires_at
            .map(|end| end.saturating_duration_since(Instant::now()))
    }

    /// Local cancellation across worker clones; this does not revoke a provider grant.
    pub fn invalidate(&self) {
        self.invalidated.store(true, Ordering::Release);
    }

    /// Detach only a validated, generation-fenced storage operation from the
    /// transport lifecycle. A normal window close may invalidate transport
    /// clones while this required write finishes, but provider expiry remains
    /// authoritative and logout still cancels the storage operation's ticket.
    pub fn clone_for_storage(&self) -> Option<Self> {
        (!self.is_expired()).then(|| {
            let mut token = Self::new(self.value.clone(), self.expires_at);
            token.saved_account = self.saved_account.clone();
            token
        })
    }

    pub fn offline_account(&self) -> Option<&SavedAccount> {
        self.saved_account
            .as_ref()
            .filter(|_| !self.is_invalidated())
    }

    /// The local account remains eligible after natural expiry. An explicit
    /// invalidation retires the shared lifecycle even for local use.
    pub fn retains_expired_account(&self) -> bool {
        !self.is_invalidated() && self.lifetime_elapsed() && self.saved_account.is_some()
    }

    pub fn saved_account(&self) -> Option<&SavedAccount> {
        self.saved_account.as_ref()
    }

    pub fn set_saved_account(&mut self, account: SavedAccount) {
        self.saved_account = Some(account);
    }

    pub fn new(value: Zeroizing<String>, expires_at: Option<Instant>) -> Self {
        Self {
            value,
            expires_at,
            invalidated: Arc::new(AtomicBool::new(false)),
            saved_account: None,
        }
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn for_test(value: &str, lifetime: std::time::Duration) -> Self {
        Self::new(
            Zeroizing::new(value.to_owned()),
            Some(Instant::now() + lifetime),
        )
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken([redacted])")
    }
}

/// Facts identifying the validated session currently owned by the client.
pub struct RequestSession<'a> {
    pub closed: bool,
    pub generation: u64,
    pub token: Option<&'a AccessToken>,
}

impl RequestSession<'_> {
    pub fn owns(&self, generation: u64, lifecycle: &AccessToken) -> bool {
        self.generation == generation && self.owns_lifecycle(lifecycle)
    }

    /// A definitive provider refusal can still retire the same local account
    /// after a transition offline. Natural expiry alone does not retire it.
    pub fn owns_suspended(
        &self,
        generation: u64,
        lifecycle: &AccessToken,
        suspended_generation: Option<u64>,
        offline_scope: Option<&AccountScope>,
    ) -> bool {
        suspended_generation == Some(generation)
            && self.owns_lifecycle(lifecycle)
            && lifecycle
                .saved_account()
                .is_some_and(|account| offline_scope == Some(&account.scope))
    }

    fn owns_lifecycle(&self, lifecycle: &AccessToken) -> bool {
        !self.closed
            && !lifecycle.is_invalidated()
            && self
                .token
                .is_some_and(|token| token.same_lifecycle(lifecycle))
    }
}

/// Durable barriers supplied by the client's protected persistence adapter.
pub struct OfflineAccess {
    pub enabled: bool,
    pub ready: bool,
    pub closed: bool,
    pub critical: bool,
    pub forget_pending: bool,
    pub remember_login: bool,
}

impl OfflineAccess {
    pub fn permits(&self, account: &SavedAccount, admission: OfflineAdmission<'_>) -> bool {
        self.enabled
            && self.ready
            && !self.closed
            && !self.critical
            && !self.forget_pending
            && self.remember_login
            && match admission {
                OfflineAdmission::Restore { current_ticket } => current_ticket,
                OfflineAdmission::Suspend { remembered, scope } => {
                    remembered && scope == Some(&account.scope)
                }
            }
    }
}

pub enum OfflineAdmission<'a> {
    Restore {
        current_ticket: bool,
    },
    Suspend {
        remembered: bool,
        scope: Option<&'a AccountScope>,
    },
}

pub enum Reconnect {
    Verified(SavedAccount),
    Expired,
    Retire,
    Inconclusive,
}

impl Reconnect {
    pub fn decide(
        result: Result<SavedAccount, crate::music::MusicError>,
        active_scope: Option<&AccountScope>,
    ) -> Self {
        match result {
            Ok(account) if active_scope == Some(&account.scope) => Self::Verified(account),
            Ok(_) => Self::Retire,
            Err(crate::music::MusicError::SessionExpired) => Self::Expired,
            Err(error) if error.confirms_access_refusal() => Self::Retire,
            Err(_) => Self::Inconclusive,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn token_debug_never_contains_credentials_and_expiry_is_observed() {
        let token = AccessToken::for_test("synthetic-private-token", Duration::ZERO);
        assert!(token.is_expired());
        assert_eq!(token.expose(), "synthetic-private-token");
        assert_eq!(format!("{token:?}"), "AccessToken([redacted])");
        let unknown_expiry =
            AccessToken::new(Zeroizing::new("synthetic-private-token".into()), None);
        assert!(!unknown_expiry.is_expired());
        let worker = unknown_expiry.clone();
        unknown_expiry.invalidate();
        assert!(
            worker.is_expired(),
            "Logout invalidates queued worker clones locally"
        );
    }

    #[test]
    fn only_the_same_suspended_lifecycle_can_revoke_the_bound_offline_account() {
        let scope = AccountScope::from_account_id("42").unwrap();
        let other_scope = AccountScope::from_account_id("43").unwrap();
        let mut token = AccessToken::for_test("synthetic-offline-token", Duration::ZERO);
        token.set_saved_account(SavedAccount::new(scope.clone(), "Synthetic"));
        let worker = token.clone();
        let request = RequestSession {
            closed: false,
            generation: 3,
            token: Some(&token),
        };
        assert!(!request.owns(2, &worker));
        assert!(worker.retains_expired_account());
        assert!(request.owns_suspended(2, &worker, Some(2), Some(&scope)));
        assert!(!request.owns_suspended(2, &worker, Some(2), Some(&other_scope)));
        let duplicate = AccessToken::for_test("synthetic-offline-token", Duration::ZERO);
        assert!(!request.owns_suspended(2, &duplicate, Some(2), Some(&scope)));
        token.invalidate();
        assert!(!request.owns_suspended(2, &worker, Some(2), Some(&scope)));
        assert!(!worker.retains_expired_account());
    }

    #[test]
    fn detached_storage_token_preserves_expiry_without_transport_invalidation() {
        let token = AccessToken::for_test("synthetic-storage-token", Duration::from_secs(60));
        let detached = token.clone_for_storage().unwrap();
        assert_eq!(token.expires_at, detached.expires_at);
        token.invalidate();
        assert!(!detached.is_expired());
        assert!(token.clone_for_storage().is_none());
        let expired = AccessToken::for_test("synthetic-expired-token", Duration::ZERO);
        assert!(expired.clone_for_storage().is_none());
    }
}
