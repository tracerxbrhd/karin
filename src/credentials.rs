// SPDX-License-Identifier: GPL-3.0-or-later
//! Scoped secure storage. Call the synchronous operations on a bounded worker,
//! never on GTK's main thread. No password, cookie or media URI belongs here.

use crate::{cache::AccountScope, session::AccessToken};
use gtk::{gio, glib};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

mod portal;
mod secret_service;

const MAX_TOKEN: usize = 8192;
const MAX_ACCOUNT_NAME: usize = 512;
const ACCOUNT_HEADER: &[u8] = b"\0Karin account credential v1\0";
const MAX_CREDENTIAL: usize = MAX_TOKEN + ACCOUNT_HEADER.len() + 32 + 8 + 2 + MAX_ACCOUNT_NAME;
const CALL_TIMEOUT_MS: i32 = 10_000;
const INTERACTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    SecretService,
    SecretPortal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error("Secure storage is unavailable.")]
    Unavailable,
    #[error("Secure storage is locked.")]
    Locked,
    #[error("The secure-storage operation was cancelled.")]
    Cancelled,
    #[error("The saved credential is malformed or cannot be decrypted.")]
    Corrupt,
    #[error("Secure-storage access was denied.")]
    Permission,
    #[error("Secure storage did not respond in time.")]
    Timeout,
    #[error("The private credential file could not be accessed.")]
    Io,
    #[error("Secure storage did not confirm the requested operation.")]
    Unconfirmed,
}

impl StorageError {
    pub const fn user_message(self) -> &'static str {
        match self {
            Self::Unavailable => {
                "Защищённое хранилище недоступно. Вход действует только в этом запуске."
            }
            Self::Locked => {
                "Хранилище заблокировано. Разблокируйте системный кошелёк и повторите попытку."
            }
            Self::Cancelled => "Действие с защищённым хранилищем отменено.",
            Self::Corrupt => {
                "Сохранённый вход повреждён или недоступен для расшифровки. Войдите снова."
            }
            Self::Permission => "Система не разрешила доступ к защищённому хранилищу.",
            Self::Timeout => "Защищённое хранилище не ответило вовремя. Повторите попытку.",
            Self::Io => "Не удалось прочитать или обновить защищённые данные Karin.",
            Self::Unconfirmed => {
                "Результат изменения сохранённого входа не подтверждён. Повторите попытку."
            }
        }
    }
}

/// Cancellation can be shared across UI and worker threads; its Debug contains
/// no D-Bus error, file path, provider response or credential.
#[derive(Clone, Default)]
pub struct Cancellation(gio::Cancellable);

impl Cancellation {
    pub fn new() -> Self {
        Self(gio::Cancellable::new())
    }
    pub fn cancel(&self) {
        use gio::prelude::CancellableExt;
        self.0.cancel();
    }
    pub fn is_cancelled(&self) -> bool {
        use gio::prelude::CancellableExt;
        self.0.is_cancelled()
    }
    pub(crate) fn check(&self) -> Result<(), StorageError> {
        if self.is_cancelled() {
            Err(StorageError::Cancelled)
        } else {
            Ok(())
        }
    }
}
impl fmt::Debug for Cancellation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cancellation")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

/// Cached identity bound to a credential inside the same protected record.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SavedAccount {
    pub(crate) scope: AccountScope,
    display_name: String,
}

impl SavedAccount {
    // The v1 record stored the rendered placeholder alongside real names.
    const FALLBACK_RU: &str = "Аккаунт Яндекс Музыки";
    const FALLBACK_EN: &str = "Yandex Music Account";

    pub(crate) fn fallback_name() -> &'static str {
        crate::i18n::tr!(Self::FALLBACK_RU, Self::FALLBACK_EN)
    }

    pub(crate) fn display_name(&self) -> &str {
        match self.display_name.as_str() {
            Self::FALLBACK_RU | Self::FALLBACK_EN => Self::fallback_name(),
            name => name,
        }
    }

    pub(crate) fn new(scope: AccountScope, display_name: &str) -> Self {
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

/// Injectable boundary for deterministic synthetic tests. Production selects
/// only an actual system backend, never an in-memory or plaintext fallback.
pub trait CredentialBackend: Send + Sync {
    fn probe(&self, cancel: &Cancellation) -> Result<BackendKind, StorageError>;
    fn load(&self, cancel: &Cancellation) -> Result<Option<AccessToken>, StorageError>;
    fn save_validated(
        &self,
        token: &AccessToken,
        cancel: &Cancellation,
    ) -> Result<(), StorageError>;
    fn delete(&self, cancel: &Cancellation) -> Result<(), StorageError>;
}

#[derive(Clone)]
pub struct CredentialStore {
    backend: Arc<dyn CredentialBackend>,
}

#[derive(Clone, Copy)]
enum CredentialScope {
    Ordinary,
    IndependentAuth,
}

impl CredentialScope {
    fn data_directory(self) -> PathBuf {
        let name = match self {
            Self::Ordinary => "credentials",
            Self::IndependentAuth => "independent-auth-credentials",
        };
        glib::user_data_dir().join(crate::config::APP_ID).join(name)
    }
}

/// Serializes local independent credential operations across processes. The
/// durable marker suppresses restore until an interrupted write or logout is
/// explicitly resolved. Dropping the directory descriptor releases the lock.
pub(crate) struct IndependentCredentialGuard {
    marker: portal::Directory,
}

impl IndependentCredentialGuard {
    pub(crate) fn acquire_at(path: &Path, cancel: &Cancellation) -> Result<Self, StorageError> {
        cancel.check()?;
        let marker = portal::Directory::independent_guard(path)?;
        cancel.check()?;
        Ok(Self { marker })
    }

    pub(crate) fn pending(&self) -> Result<bool, StorageError> {
        self.marker.read().map(|marker| marker.is_some())
    }

    pub(crate) fn mark_pending(&self, cancel: &Cancellation) -> Result<(), StorageError> {
        self.marker
            .write(b"Karin independent credential pending v1\n", cancel)
    }

    pub(crate) fn clear_pending(&self) -> Result<(), StorageError> {
        self.marker.delete()
    }
}

impl fmt::Debug for CredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CredentialStore([system backend])")
    }
}

impl CredentialStore {
    pub fn system() -> Self {
        Self::system_for_scope(CredentialScope::Ordinary)
    }

    /// The local independent sign-in must never load or replace an ordinary
    /// Karin credential. The backends bind storage to the sign-in scope.
    pub(crate) fn independent_auth() -> Self {
        Self::system_for_scope(CredentialScope::IndependentAuth)
    }

    pub(crate) fn independent_auth_directory() -> PathBuf {
        CredentialScope::IndependentAuth.data_directory()
    }

    fn system_for_scope(scope: CredentialScope) -> Self {
        let flatpak = std::path::Path::new("/.flatpak-info").is_file();
        Self::for_scope(flatpak, scope.data_directory(), scope)
    }

    /// Explicit paths/backends support isolated fixtures and packaging tests.
    /// `flatpak` chooses the portal, never a silent direct-session-bus grant.
    pub fn for_environment(flatpak: bool, private_directory: PathBuf) -> Self {
        Self::for_scope(flatpak, private_directory, CredentialScope::Ordinary)
    }

    fn for_scope(flatpak: bool, private_directory: PathBuf, scope: CredentialScope) -> Self {
        if flatpak {
            Self::with_backend(portal::PortalBackend::new(private_directory, scope))
        } else {
            Self::with_backend(secret_service::SecretServiceBackend::new(
                private_directory,
                scope,
            ))
        }
    }

    pub fn with_backend(backend: impl CredentialBackend + 'static) -> Self {
        Self {
            backend: Arc::new(backend),
        }
    }
    pub fn probe(&self, cancel: &Cancellation) -> Result<BackendKind, StorageError> {
        cancel.check()?;
        self.backend.probe(cancel)
    }
    pub fn load(&self, cancel: &Cancellation) -> Result<Option<AccessToken>, StorageError> {
        cancel.check()?;
        self.backend.load(cancel)
    }
    /// Caller must have independently validated this token with MusicService.
    pub fn save_validated(
        &self,
        token: &AccessToken,
        cancel: &Cancellation,
    ) -> Result<(), StorageError> {
        cancel.check()?;
        if token.is_expired() {
            return Err(StorageError::Cancelled);
        }
        validate_token(token.expose().as_bytes())?;
        self.backend.save_validated(token, cancel)
    }
    /// Success means absence was checked, not just that deletion was requested.
    pub fn delete(&self, cancel: &Cancellation) -> Result<(), StorageError> {
        cancel.check()?;
        self.backend.delete(cancel)
    }
}

fn validate_token(value: &[u8]) -> Result<(), StorageError> {
    if value.is_empty() || value.len() > MAX_TOKEN || !value.iter().all(|b| (33..=126).contains(b))
    {
        return Err(StorageError::Corrupt);
    }
    Ok(())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

struct CredentialRecord<'a> {
    token: &'a str,
    account: Option<SavedAccount>,
    expiry_unix: u64,
}

fn credential_payload(token: &AccessToken) -> Zeroizing<Vec<u8>> {
    let Some(account) = token.saved_account() else {
        return Zeroizing::new(token.expose().as_bytes().to_vec());
    };
    let name = account.display_name.as_bytes();
    let mut payload = Zeroizing::new(Vec::with_capacity(
        ACCOUNT_HEADER.len() + 32 + 8 + 2 + name.len() + token.expose().len(),
    ));
    payload.extend_from_slice(ACCOUNT_HEADER);
    payload.extend_from_slice(account.scope.protected_identity());
    let expiry = token.remaining_lifetime().map_or(0, |remaining| {
        unix_now().saturating_add(remaining.as_secs()).max(1)
    });
    payload.extend_from_slice(&expiry.to_be_bytes());
    payload.extend_from_slice(&(name.len() as u16).to_be_bytes());
    payload.extend_from_slice(name);
    payload.extend_from_slice(token.expose().as_bytes());
    payload
}

fn parse_credential(value: &[u8]) -> Result<CredentialRecord<'_>, StorageError> {
    let (token, account, expiry_unix) = if let Some(record) = value.strip_prefix(ACCOUNT_HEADER) {
        let (key, rest) = record
            .split_first_chunk::<32>()
            .ok_or(StorageError::Corrupt)?;
        let (expiry, rest) = rest.split_first_chunk::<8>().ok_or(StorageError::Corrupt)?;
        let (size, rest) = rest.split_first_chunk::<2>().ok_or(StorageError::Corrupt)?;
        let size = usize::from(u16::from_be_bytes(*size));
        if size == 0 || size > MAX_ACCOUNT_NAME {
            return Err(StorageError::Corrupt);
        }
        let (name, token) = rest.split_at_checked(size).ok_or(StorageError::Corrupt)?;
        let name = std::str::from_utf8(name).map_err(|_| StorageError::Corrupt)?;
        if name.trim().is_empty() || name.chars().any(char::is_control) {
            return Err(StorageError::Corrupt);
        }
        let account = SavedAccount {
            scope: AccountScope::from_protected_identity(*key),
            display_name: name.to_owned(),
        };
        (token, Some(account), u64::from_be_bytes(*expiry))
    } else {
        (value, None, 0)
    };
    validate_token(token)?;
    let token = std::str::from_utf8(token).map_err(|_| StorageError::Corrupt)?;
    Ok(CredentialRecord {
        token,
        account,
        expiry_unix,
    })
}

fn restored_token(value: Zeroizing<Vec<u8>>) -> Result<AccessToken, StorageError> {
    let record = parse_credential(&value)?;
    let expiry = if record.expiry_unix == 0 {
        None
    } else {
        let remaining = Duration::from_secs(record.expiry_unix.saturating_sub(unix_now()));
        Some(
            Instant::now()
                .checked_add(remaining)
                .ok_or(StorageError::Corrupt)?,
        )
    };
    let mut token = AccessToken::new(Zeroizing::new(record.token.to_owned()), expiry);
    if let Some(account) = record.account {
        token.set_saved_account(account);
    }
    Ok(token)
}

/// Private connection: unrelated application portal replies are not observed.
struct BusConnection(gio::DBusConnection);
impl std::ops::Deref for BusConnection {
    type Target = gio::DBusConnection;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Drop for BusConnection {
    fn drop(&mut self) {
        // This is a private local connection. Closing it also retires portal
        // requests bound to this caller, rather than leaving a shared bus alive.
        let _ = self.0.close_sync(gio::Cancellable::NONE);
    }
}
fn connection(cancel: &Cancellation) -> Result<BusConnection, StorageError> {
    cancel.check()?;
    let address =
        std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(|_| StorageError::Unavailable)?;
    // Linux desktops and Flatpak use a local Unix bus. Never auto-launch a bus
    // or forward a credential to a user-configured TCP fallback.
    if !address.starts_with("unix:") || address.len() > 4096 || address.contains(';') {
        return Err(StorageError::Unavailable);
    }
    connect_address(&address, cancel, std::time::Duration::from_secs(10))
}
fn connect_address(
    address: &str,
    cancel: &Cancellation,
    deadline: std::time::Duration,
) -> Result<BusConnection, StorageError> {
    use gio::prelude::CancellableExtManual;
    cancel.check()?;
    let local = Cancellation::new();
    let forward = local.clone();
    let link = cancel.0.connect_cancelled(move |_| forward.cancel());
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let timed_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let elapsed = timed_out.clone();
    let cancellation = local.clone();
    let timer = std::thread::spawn(move || {
        if matches!(
            wait.recv_timeout(deadline),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            elapsed.store(true, std::sync::atomic::Ordering::Release);
            cancellation.cancel();
        }
    });
    let result = gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None::<&gio::DBusAuthObserver>,
        Some(&local.0),
    )
    .map_err(map_error);
    drop(done);
    let _ = timer.join();
    if let Some(link) = link {
        cancel.0.disconnect_cancelled(link);
    }
    if cancel.is_cancelled() {
        return Err(StorageError::Cancelled);
    }
    if timed_out.load(std::sync::atomic::Ordering::Acquire) {
        Err(StorageError::Timeout)
    } else {
        result.map(|connection| {
            connection.set_exit_on_close(false);
            BusConnection(connection)
        })
    }
}

fn with_context<T>(
    body: impl FnOnce(&glib::MainContext) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| body(&context))
        .map_err(|_| StorageError::Unavailable)?
}

fn call(
    connection: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<&glib::Variant>,
    cancel: &Cancellation,
) -> Result<glib::Variant, StorageError> {
    cancel.check()?;
    connection
        .call_sync(
            Some(destination),
            path,
            interface,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            Some(&cancel.0),
        )
        .map_err(map_error)
}

fn map_error(error: glib::Error) -> StorageError {
    if error.matches(gio::IOErrorEnum::Cancelled) {
        return StorageError::Cancelled;
    }
    if error.matches(gio::IOErrorEnum::TimedOut)
        || error.matches(gio::DBusError::TimedOut)
        || error.matches(gio::DBusError::Timeout)
        || error.matches(gio::DBusError::NoReply)
    {
        return StorageError::Timeout;
    }
    if error.matches(gio::IOErrorEnum::PermissionDenied)
        || error.matches(gio::DBusError::AccessDenied)
        || error.matches(gio::DBusError::AuthFailed)
    {
        return StorageError::Permission;
    }
    if gio::DBusError::remote_error(&error).as_deref()
        == Some("org.freedesktop.Secret.Error.IsLocked")
    {
        return StorageError::Locked;
    }
    if error.matches(gio::DBusError::ServiceUnknown)
        || error.matches(gio::DBusError::NameHasNoOwner)
        || error.matches(gio::DBusError::UnknownInterface)
        || error.matches(gio::DBusError::UnknownMethod)
        || error.matches(gio::IOErrorEnum::NotConnected)
        || error.matches(gio::IOErrorEnum::Closed)
    {
        return StorageError::Unavailable;
    }
    StorageError::Unconfirmed
}

#[cfg(test)]
mod tests;
