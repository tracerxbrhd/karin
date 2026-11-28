// SPDX-License-Identifier: GPL-3.0-or-later
//! Source-independent playback on a dedicated worker, separate from service access.
//!
//! Public source constructors accept local files or an opaque resolver-issued
//! remote source. No raw URL/token constructor is exposed to callers. No source
//! paths, resource URLs or native decoder messages are exposed
//! in snapshots/errors. Commands and shutdown never wait for GStreamer on GTK.

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::Write,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gst::prelude::*;
use gstreamer as gst;
use reqwest::Url;
use thiserror::Error;
use zeroize::Zeroizing;

#[cfg(test)]
mod cache_tests;
mod remote;
#[cfg(test)]
mod remote_tests;
mod renderer;
mod transitions;

pub use transitions::{TransitionDiagnosticError, TransitionReport, run_transition_diagnostic};

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const TRANSITION_TIMEOUT: Duration = Duration::from_secs(5);
const QUEUE_CAPACITY: usize = 32;
const DIAGNOSTIC_WAV_RATE: u32 = 22_050;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackOutput {
    /// Real decoding and clocked playback, without a physical sound device.
    Fakesink,
    /// Physical output must only follow an explicit developer/user action.
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Ready,
    Playing,
    Paused,
    Stopped,
    Ended,
    Error,
}

/// Actual worker-owned source of the current native pipeline. No resource URI,
/// account identifier or transport credential crosses the snapshot boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackSourceKind {
    #[default]
    None,
    LocalFile,
    RemoteHttps,
    CachedFile,
}

/// Deliberately excludes source names, URLs, native debug strings and metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackSnapshot {
    pub state: PlaybackState,
    pub source_kind: PlaybackSourceKind,
    /// Memory-only age of the current source admission. It does not interrupt
    /// Playing or Pause and carries no resource identity or URL.
    pub source_expired: bool,
    /// Cumulative worker-observed Playing time for this prepared generation.
    /// Monotonic and independent of media position, seeks and GTK polling. It
    /// freezes outside confirmed Playing and resets only on source replacement.
    /// Precision follows native worker polling; blocked plugins can delay native
    /// state/EOS observation. This is not a sample-accurate audibility measure.
    pub playing_time: Duration,
    pub position: Option<Duration>,
    pub duration: Option<Duration>,
    pub seekable: bool,
    pub volume: f64,
    pub last_error: Option<PlaybackError>,
    pub worker_running: bool,
    /// Changes when a source is replaced; old pipeline messages cannot apply.
    pub generation: u64,
    /// Internal native-source replacement acknowledgement. Same-occurrence
    /// renewals preserve generation while retiring the old pipeline/bus.
    pub source_revision: u64,
    /// Monotonic per-controller count of seeks accepted by native GStreamer.
    /// Queue admission alone and failed seek commands do not advance it.
    pub seek_serial: u64,
    /// Target of that successful native seek, not an extrapolated clock value.
    /// Retained across stop/prepare; compare both serial and source generation.
    pub seek_position: Option<Duration>,
    /// Successor selected by the output clock, within this controller only.
    pub(crate) handoff: Option<u64>,
    pub(crate) transitions_active: bool,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Idle,
            source_kind: PlaybackSourceKind::None,
            source_expired: false,
            playing_time: Duration::ZERO,
            position: None,
            duration: None,
            seekable: false,
            volume: 0.5,
            last_error: None,
            worker_running: true,
            generation: 0,
            source_revision: 0,
            seek_serial: 0,
            seek_position: None,
            handoff: None,
            transitions_active: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PlaybackError {
    #[error("The playback worker could not start.")]
    WorkerUnavailable,
    #[error("GStreamer could not initialize.")]
    Initialization,
    #[error("The media source is unavailable or is not supported.")]
    SourceUnavailable,
    /// A local-first candidate failed before actual Playing. The application
    /// may resolve one online replacement on its existing resolution worker.
    #[error("The cached source needs a fresh online replacement.")]
    CachedSourceUnavailable,
    #[error("The playback source admission has expired; resolve it again.")]
    SourceExpired,
    #[error("The remote playback source violates its transport policy.")]
    SourcePolicy,
    #[error("The media server rejected playback (HTTP {0}).")]
    RemoteHttp(u16),
    #[error("The required playback or audio-output component is unavailable.")]
    Pipeline,
    #[error("The media could not be decoded or the audio output failed.")]
    Playback,
    #[error("The playback state transition failed.")]
    StateChange,
    #[error("The playback state transition timed out.")]
    Timeout,
    #[error("This action is unavailable in the current playback state.")]
    InvalidState,
    #[error("Volume must be a finite number between zero and one.")]
    InvalidVolume,
    #[error("The requested seek position is invalid or outside this media.")]
    InvalidSeek,
    #[error("The current media does not support seeking.")]
    NotSeekable,
    #[error("The media could not seek to the requested position.")]
    SeekFailed,
    #[error("The playback command queue is full; try again shortly.")]
    QueueFull,
    #[error("The playback controller is shutting down.")]
    ShuttingDown,
    #[error("The generated developer media could not be created.")]
    DiagnosticMedia,
}

#[derive(Clone)]
pub struct PlaybackSource {
    path: PathBuf,
    remote: Option<RemotePlaybackSource>,
    // Keeps the verified inode alive across cache Clear/eviction. GStreamer
    // opens this descriptor through /proc, never the replaceable cache path.
    cached_file: Option<Arc<File>>,
    cache_admission: Option<Arc<crate::audio_cache::Hit>>,
    cache_fallback: Option<RemotePlaybackSource>,
}

impl fmt::Debug for PlaybackSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(if self.remote.is_some() {
            "PlaybackSource::RemoteHttps([redacted])"
        } else if self.cached_file.is_some() {
            "PlaybackSource::CachedFile([redacted])"
        } else {
            "PlaybackSource::LocalFile([redacted])"
        })
    }
}

impl PlaybackSource {
    fn admission_expired(&self, now: Instant) -> bool {
        self.remote
            .as_ref()
            .is_some_and(RemotePlaybackSource::is_expired)
            || self
                .cache_fallback
                .as_ref()
                .is_some_and(RemotePlaybackSource::is_expired)
            || self
                .cache_admission
                .as_ref()
                .is_some_and(|hit| hit.admission_expired_at(now))
    }
    /// This filesystem validation may block; perform it on a worker for GTK.
    pub fn local_file(path: impl AsRef<Path>) -> Result<Self, PlaybackError> {
        let path = fs::canonicalize(path).map_err(|_| PlaybackError::SourceUnavailable)?;
        if !path.is_file() {
            return Err(PlaybackError::SourceUnavailable);
        }
        Ok(Self {
            path,
            remote: None,
            cached_file: None,
            cache_admission: None,
            cache_fallback: None,
        })
    }

    /// Only an opaque, short-lived source issued by the service resolver can
    /// reach this path. In particular this is not a URL/token entry point.
    pub fn remote(source: RemotePlaybackSource) -> Self {
        Self {
            path: PathBuf::new(),
            remote: Some(source),
            cached_file: None,
            cache_admission: None,
            cache_fallback: None,
        }
    }

    /// Memory-only admission/pinning of the exact read-only inode already
    /// checked for type, privacy and integrity by AudioCache's worker. No fstat,
    /// path reopen or cache scan belongs on this selection boundary.
    /// `/proc/self/fd` stays inside the application, including Flatpak; keeping
    /// the descriptor prevents Clear/eviction from breaking active playback.
    pub(crate) fn cached_file(
        hit: crate::audio_cache::Hit,
        fallback: RemotePlaybackSource,
    ) -> Result<Self, PlaybackError> {
        if fallback.is_expired() {
            return Err(PlaybackError::SourceExpired);
        }
        let mut source = Self::cached_file_local(hit)?;
        source.cache_fallback = Some(fallback);
        Ok(source)
    }

    /// A current application-level access/selection check and a fresh private
    /// response can admit a cache hit without first obtaining another CDN URI.
    /// A later admission/decoder failure is reported to the application's
    /// existing resolution worker; neither GTK nor this media worker resolves
    /// network sources.
    pub(crate) fn cached_file_local(hit: crate::audio_cache::Hit) -> Result<Self, PlaybackError> {
        let file = hit
            .admit_file()
            .map_err(|_| PlaybackError::SourceUnavailable)?;
        Ok(Self {
            path: PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd())),
            remote: None,
            cached_file: Some(file),
            cache_admission: Some(Arc::new(hit)),
            cache_fallback: None,
        })
    }

    /// Memory-only final admission, also repeated before the native open. This
    /// never reopens a path or hashes a file on GTK/the playback worker.
    pub(crate) fn cache_needs_online_resolution(&self) -> bool {
        self.cache_fallback.is_none()
            && self
                .cache_admission
                .as_ref()
                .is_some_and(|hit| hit.admit_file().is_err())
    }

    /// Memory-only final GTK admission, repeated by the playback worker before
    /// opening the cached source. Clear/revocation retires unadmitted hits.
    pub(crate) fn admit_cache_or_online(self) -> Self {
        if self.cache_admission.as_ref().is_some_and(|hit| {
            hit.admit_file().is_err()
                || self
                    .cache_fallback
                    .as_ref()
                    .is_some_and(RemotePlaybackSource::is_expired)
        }) && let Some(fallback) = self.cache_fallback.clone()
        {
            return Self::remote(fallback);
        }
        self
    }

    pub(crate) fn is_cached(&self) -> bool {
        self.cached_file.is_some()
    }
}

/// In-memory admission for a server-described legacy media resource. The
/// monotonic deadline limits new connections; it is not a parsed server expiry
/// and does not interrupt an already playing track when admission ages out.
#[derive(Clone)]
pub struct RemotePlaybackSource {
    uri: Zeroizing<String>,
    expires_at: Instant,
    #[cfg(test)]
    test_age: Arc<AtomicU64>,
    http_resource: Option<Arc<crate::stream::HttpResourceIdentity>>,
    loopback_composition: bool,
    #[cfg(test)]
    ca_file: Option<PathBuf>,
}

impl fmt::Debug for RemotePlaybackSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RemotePlaybackSource([redacted])")
    }
}

/// Admit a canonical server name in the dedicated, already supported storage
/// zone. The fresh official descriptor chooses the server; a historical server
/// numbering layout is not an origin boundary. Nested labels and other Yandex
/// zones are not admitted here. HTTPS, port and resource-path checks remain at
/// the sealed-source boundary below.
pub(crate) fn permitted_media_host(host: &str) -> bool {
    if !host.is_ascii() {
        return false;
    }
    let Some(label) = host.strip_suffix(".storage.yandex.net") else {
        return false;
    };
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    (1..=63).contains(&label.len())
        && label.as_bytes().first().copied().is_some_and(alphanumeric)
        && label.as_bytes().last().copied().is_some_and(alphanumeric)
        && label.bytes().all(|byte| alphanumeric(byte) || byte == b'-')
}

impl RemotePlaybackSource {
    pub(crate) fn from_resolver(uri: &str, expires_at: Instant) -> Result<Self, PlaybackError> {
        let url = checked_remote_url(uri)?;
        if url.scheme() != "https"
            || url.port_or_known_default() != Some(443)
            || !url.host_str().is_some_and(permitted_media_host)
        {
            return Err(PlaybackError::SourcePolicy);
        }
        Self::new_admission(url.as_str(), expires_at)
    }

    fn new_admission(uri: &str, expires_at: Instant) -> Result<Self, PlaybackError> {
        let remaining = expires_at
            .checked_duration_since(Instant::now())
            .ok_or(PlaybackError::SourceExpired)?;
        if remaining.is_zero() || remaining > Duration::from_secs(120) {
            return Err(PlaybackError::SourceExpired);
        }
        Ok(Self {
            uri: Zeroizing::new(uri.to_owned()),
            expires_at,
            #[cfg(test)]
            test_age: Arc::new(AtomicU64::new(0)),
            http_resource: None,
            loopback_composition: false,
            #[cfg(test)]
            ca_file: None,
        })
    }

    pub fn is_expired(&self) -> bool {
        let now = Instant::now();
        #[cfg(test)]
        let now = now
            .checked_add(Duration::from_nanos(self.test_age.load(Ordering::Acquire)))
            .unwrap_or(self.expires_at);
        now >= self.expires_at
    }

    /// Opaque exact-request binding for a private HTTP cache record. A renewed
    /// signed address intentionally has a different binding; this is not an
    /// assertion that the underlying audio has changed.
    pub(crate) fn http_cache_uri_hash(&self) -> [u8; 32] {
        if let Some(identity) = &self.http_resource {
            // Tests map transport to loopback, but trust/validator scope must
            // still describe the provider URI, including its real origin.
            return identity.request_hash();
        }
        let mut context = ring::digest::Context::new(&ring::digest::SHA256);
        context.update(b"Karin private HTTP media request v1\0");
        context.update(self.uri.as_bytes());
        let mut result = [0; 32];
        result.copy_from_slice(context.finish().as_ref());
        result
    }

    /// The descriptor's validated MP3 file locator and encoding are distinct
    /// from its transient signed request address. This binding never proves
    /// immutability or a shared validator scope: an opaque validator additionally
    /// requires the exact compatible request URI and full length. A complete
    /// representation digest can independently prove bytes across locators.
    pub(crate) fn http_cache_resource_hash(&self) -> [u8; 32] {
        self.http_resource
            .as_ref()
            .map(|identity| identity.hash())
            .unwrap_or_else(|| self.http_cache_uri_hash())
    }

    pub(crate) fn http_cache_binding(
        &self,
    ) -> Option<crate::audio_cache::http_policy::ResourceBinding> {
        self.http_resource
            .as_ref()
            .map(|identity| identity.binding())
    }

    pub(crate) fn with_http_cache_resource(
        mut self,
        identity: crate::stream::HttpResourceIdentity,
    ) -> Self {
        self.http_resource = Some(Arc::new(identity));
        self
    }

    /// The existing resolver is the sole source of this sealed address. The
    /// cache transport still rechecks its narrow HTTPS/host/path/deadline policy
    /// before a revalidation or cache request; no caller-supplied URL is accepted.
    pub(crate) fn http_cache_probe_url(&self) -> Result<Url, PlaybackError> {
        if self.is_expired() {
            return Err(PlaybackError::SourceExpired);
        }
        let url = checked_remote_url(self.uri.as_str())?;
        let permitted = url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.host_str().is_some_and(permitted_media_host);
        let permitted = permitted
            || (self.loopback_composition
                && url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
                && url.port().is_some_and(|port| port != 0));
        if !permitted {
            return Err(PlaybackError::SourcePolicy);
        }
        Ok(url)
    }

    #[cfg(test)]
    pub(crate) fn from_test_resolver(
        uri: &str,
        expires_at: Instant,
    ) -> Result<Self, PlaybackError> {
        Self::from_loopback_composition(uri, expires_at)
    }

    pub(crate) fn from_loopback_composition(
        uri: &str,
        expires_at: Instant,
    ) -> Result<Self, PlaybackError> {
        let url = checked_remote_url(uri)?;
        if url.scheme() != "http"
            || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            || url.port().is_none_or(|port| port == 0)
        {
            return Err(PlaybackError::SourcePolicy);
        }
        let mut source = Self::new_admission(url.as_str(), expires_at)?;
        source.loopback_composition = true;
        Ok(source)
    }
}

fn checked_remote_url(uri: &str) -> Result<Url, PlaybackError> {
    if uri.len() > 4096
        || !uri.is_ascii()
        || uri
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control() || byte == b'\\')
    {
        return Err(PlaybackError::SourcePolicy);
    }
    let authority = uri
        .split_once("://")
        .map(|(_, tail)| tail)
        .and_then(|tail| tail.split(['/', '?', '#']).next())
        .ok_or(PlaybackError::SourcePolicy)?;
    // Url deliberately normalizes an empty userinfo/port away. Those raw forms
    // still violate the no-userinfo, exact-origin admission contract.
    if authority.is_empty() || authority.contains('@') || authority.ends_with(':') {
        return Err(PlaybackError::SourcePolicy);
    }
    let url = Url::parse(uri).map_err(|_| PlaybackError::SourcePolicy)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url
            .path()
            .strip_prefix("/get-mp3/")
            .is_some_and(|path| !path.is_empty())
    {
        return Err(PlaybackError::SourcePolicy);
    }
    Ok(url)
}

enum Command {
    Prepare(PlaybackSource, Option<Duration>),
    Play,
    Pause,
    Resume,
    Stop,
    Volume(f64),
    Seek(Duration, Option<u64>),
    Renew(PlaybackSource, Option<Duration>, bool),
    Stage(u64, renderer::Staged),
    #[cfg(test)]
    AdvanceSourceAge(Duration),
    #[cfg(test)]
    ExpireNextResume,
}

struct Shared {
    snapshot: Mutex<PlaybackSnapshot>,
    shutdown: AtomicBool,
    #[cfg(test)]
    pipelines: Mutex<Vec<gst::glib::WeakRef<gst::Element>>>,
}

impl Shared {
    fn snapshot(&self) -> MutexGuard<'_, PlaybackSnapshot> {
        self.snapshot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

struct Handle {
    sender: SyncSender<Command>,
    shared: Arc<Shared>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Do not join a native-media thread from the GTK main thread. The worker
        // observes this before processing further commands and owns all cleanup.
        self.shared.shutdown.store(true, Ordering::Release);
    }
}

#[derive(Clone)]
pub struct PlaybackController {
    handle: Arc<Handle>,
}

impl PlaybackController {
    /// Replace only this occurrence's temporary admission on the same worker.
    /// Network/access work belongs to the caller's existing resolver. Native
    /// preroll and position restoration complete before actual Playing.
    pub(crate) fn renew_source(
        &self,
        source: PlaybackSource,
        position: Option<Duration>,
        autoplay: bool,
    ) -> Result<(), PlaybackError> {
        if position.is_some_and(|position| position.as_nanos() > i64::MAX as u128) {
            return Err(PlaybackError::InvalidSeek);
        }
        if self.snapshot().generation == 0 {
            return Err(PlaybackError::InvalidState);
        }
        self.send(Command::Renew(source, position, autoplay))
    }

    #[cfg(test)]
    pub(crate) fn advance_source_age_for_test(&self, age: Duration) -> Result<(), PlaybackError> {
        self.send(Command::AdvanceSourceAge(age))
    }

    #[cfg(test)]
    pub(crate) fn expire_on_next_resume_for_test(&self) -> Result<(), PlaybackError> {
        self.send(Command::ExpireNextResume)
    }
    /// Spawns a worker; GStreamer initialization and media work happen there.
    pub fn new(output: PlaybackOutput) -> Result<Self, PlaybackError> {
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(PlaybackSnapshot::default()),
            shutdown: AtomicBool::new(false),
            #[cfg(test)]
            pipelines: Mutex::new(Vec::new()),
        });
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("karin-playback".into())
            .spawn(move || Worker::run(output, receiver, worker_shared))
            .map_err(|_| PlaybackError::WorkerUnavailable)?;
        Ok(Self {
            handle: Arc::new(Handle { sender, shared }),
        })
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.handle.shared.snapshot().clone()
    }

    fn send(&self, command: Command) -> Result<(), PlaybackError> {
        if self.handle.shared.shutdown.load(Ordering::Acquire) {
            return Err(PlaybackError::ShuttingDown);
        }
        self.handle
            .sender
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => PlaybackError::QueueFull,
                TrySendError::Disconnected(_) => PlaybackError::WorkerUnavailable,
            })
    }

    pub fn prepare(&self, source: PlaybackSource) -> Result<(), PlaybackError> {
        self.send(Command::Prepare(source, None))
    }

    pub(crate) fn prepare_transitions(
        &self,
        source: PlaybackSource,
        overlap: Duration,
    ) -> Result<(), PlaybackError> {
        self.send(Command::Prepare(
            source,
            Some(overlap.min(Duration::from_secs(8))),
        ))
    }

    pub(crate) fn stage_transition(
        &self,
        generation: u64,
        id: u64,
        source: PlaybackSource,
        valid: Arc<AtomicBool>,
    ) -> Result<(), PlaybackError> {
        self.send(Command::Stage(
            generation,
            renderer::Staged { id, source, valid },
        ))
    }

    pub fn play(&self) -> Result<(), PlaybackError> {
        self.send(Command::Play)
    }

    pub fn pause(&self) -> Result<(), PlaybackError> {
        self.send(Command::Pause)
    }

    pub fn resume(&self) -> Result<(), PlaybackError> {
        self.send(Command::Resume)
    }

    pub fn stop(&self) -> Result<(), PlaybackError> {
        self.send(Command::Stop)
    }

    pub fn set_volume(&self, volume: f64) -> Result<(), PlaybackError> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(PlaybackError::InvalidVolume);
        }
        self.send(Command::Volume(volume))
    }

    pub fn seek(&self, position: Duration) -> Result<(), PlaybackError> {
        self.send_seek(position, None)
    }

    pub(crate) fn seek_generation(
        &self,
        position: Duration,
        generation: u64,
    ) -> Result<(), PlaybackError> {
        self.send_seek(position, Some(generation))
    }

    fn send_seek(&self, position: Duration, generation: Option<u64>) -> Result<(), PlaybackError> {
        // GStreamer ClockTime reserves u64::MAX and seeks use signed offsets.
        if position.as_nanos() > i64::MAX as u128 {
            return Err(PlaybackError::InvalidSeek);
        }
        self.send(Command::Seek(position, generation))
    }

    /// Cancels queued work immediately; poll `worker_running` for cleanup.
    pub fn shutdown(&self) {
        self.handle.shared.shutdown.store(true, Ordering::Release);
    }
}

struct ActivePipeline {
    element: gst::Element,
    bus: gst::Bus,
    transport_refused: Option<Arc<AtomicBool>>,
}

impl Drop for ActivePipeline {
    fn drop(&mut self) {
        // Native calls stay on the playback worker, including stop/replacement,
        // decoder error, EOS and application shutdown.
        let _ = self.element.set_state(gst::State::Null);
    }
}

struct Pending {
    target: gst::State,
    result: PlaybackState,
    started: Instant,
}

struct SourceRestore {
    position: Option<Duration>,
    autoplay: bool,
    user_seek: bool,
}

/// Numeric telemetry owned by the existing worker, never a playback clock or
/// scheduler. Only worker-confirmed Playing intervals are admitted; seeking and
/// media duration are deliberately absent from the accounting inputs.
#[derive(Default)]
struct PlayingClock {
    total: Duration,
    since: Option<Instant>,
}

impl PlayingClock {
    fn observe(&mut self, playing: bool, now: Instant) {
        if let Some(since) = self.since {
            self.total = self
                .total
                .saturating_add(now.saturating_duration_since(since));
        }
        self.since = playing.then_some(now);
    }
}

struct Worker {
    output: PlaybackOutput,
    shared: Arc<Shared>,
    source: Option<PlaybackSource>,
    pipeline: Option<ActivePipeline>,
    renderer: Option<renderer::Renderer>,
    overlap: Option<Duration>,
    pending: Option<Pending>,
    playing: PlayingClock,
    restore: Option<SourceRestore>,
    source_played: bool,
    #[cfg(test)]
    test_age: Duration,
    #[cfg(test)]
    expire_next_resume: bool,
}

struct WorkerLifecycle(Arc<Shared>);

impl Drop for WorkerLifecycle {
    fn drop(&mut self) {
        let mut snapshot = self.0.snapshot();
        if snapshot.worker_running {
            // This also covers an unexpected worker unwind. Declared before
            // Worker, this guard runs after its pipeline has been dropped.
            snapshot.state = PlaybackState::Error;
            snapshot.source_kind = PlaybackSourceKind::None;
            snapshot.source_expired = false;
            snapshot.transitions_active = false;
            snapshot.last_error = Some(PlaybackError::WorkerUnavailable);
            snapshot.seekable = false;
            snapshot.worker_running = false;
        }
    }
}

impl Worker {
    fn source_expired(&self) -> bool {
        let now = Instant::now();
        #[cfg(test)]
        let now = now.checked_add(self.test_age).unwrap_or(now);
        self.source
            .as_ref()
            .is_some_and(|source| source.admission_expired(now))
    }

    #[cfg(test)]
    fn advance_source_age(&mut self, age: Duration) {
        self.test_age = self.test_age.saturating_add(age);
        if let Some(remote) = self
            .source
            .as_ref()
            .and_then(|source| source.remote.as_ref().or(source.cache_fallback.as_ref()))
        {
            let age = u64::try_from(age.as_nanos()).unwrap_or(u64::MAX);
            let mut previous = remote.test_age.load(Ordering::Acquire);
            loop {
                match remote.test_age.compare_exchange_weak(
                    previous,
                    previous.saturating_add(age),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(current) => previous = current,
                }
            }
        }
    }

    fn transport_refusal_error(&self) -> PlaybackError {
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.remote.is_some())
            && self.source_expired()
        {
            PlaybackError::SourceExpired
        } else {
            PlaybackError::SourcePolicy
        }
    }
    fn run(output: PlaybackOutput, receiver: Receiver<Command>, shared: Arc<Shared>) {
        let _lifecycle = WorkerLifecycle(shared.clone());
        if gst::init().is_err() {
            let mut snapshot = shared.snapshot();
            snapshot.state = PlaybackState::Error;
            snapshot.last_error = Some(PlaybackError::Initialization);
            snapshot.worker_running = false;
            return;
        }
        let mut worker = Self {
            output,
            shared,
            source: None,
            pipeline: None,
            renderer: None,
            overlap: None,
            pending: None,
            playing: PlayingClock::default(),
            restore: None,
            source_played: false,
            #[cfg(test)]
            test_age: Duration::ZERO,
            #[cfg(test)]
            expire_next_resume: false,
        };
        while !worker.shared.shutdown.load(Ordering::Acquire) {
            // Bound each batch so rapid actions cannot starve bus/timeout work.
            for _ in 0..8 {
                if worker.shared.shutdown.load(Ordering::Acquire) {
                    break;
                }
                match receiver.try_recv() {
                    Ok(command) => worker.command(command),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        worker.shared.shutdown.store(true, Ordering::Release);
                        break;
                    }
                }
            }
            // Shutdown can arrive while a native command is completing. In
            // particular, do not auto-play a renewed/prerolled source after
            // its owning window or playback intent has already been retired.
            if worker.shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            worker.poll();
            thread::sleep(POLL_INTERVAL);
        }
        worker.account_playing(false);
        worker.pending = None;
        worker.pipeline = None;
        worker.renderer = None;
        worker.source = None;
        let mut snapshot = worker.shared.snapshot();
        snapshot.state = PlaybackState::Stopped;
        snapshot.source_kind = PlaybackSourceKind::None;
        snapshot.source_expired = false;
        snapshot.transitions_active = false;
        snapshot.seekable = false;
        snapshot.worker_running = false;
    }

    fn command(&mut self, command: Command) {
        let result =
            match command {
                Command::Prepare(source, overlap) => {
                    self.account_playing(false);
                    self.pipeline = None;
                    self.renderer = None;
                    self.overlap = overlap;
                    self.pending = None;
                    self.source = Some(source);
                    self.playing = PlayingClock::default();
                    self.restore = None;
                    self.source_played = false;
                    #[cfg(test)]
                    {
                        self.test_age = Duration::ZERO;
                    }
                    {
                        let mut snapshot = self.shared.snapshot();
                        snapshot.generation += 1;
                        snapshot.source_revision = snapshot.source_revision.saturating_add(1);
                        snapshot.playing_time = Duration::ZERO;
                        snapshot.state = PlaybackState::Loading;
                        snapshot.source_kind = PlaybackSourceKind::None;
                        snapshot.source_expired = false;
                        snapshot.position = None;
                        snapshot.duration = None;
                        snapshot.seekable = false;
                        snapshot.last_error = None;
                        snapshot.handoff = None;
                        snapshot.transitions_active = false;
                    }
                    self.start_pipeline(PlaybackState::Ready)
                }
                Command::Play | Command::Resume => {
                    if let Some(restore) = &mut self.restore {
                        restore.autoplay = true;
                        return;
                    }
                    #[cfg(test)]
                    if self.expire_next_resume {
                        self.expire_next_resume = false;
                        self.advance_source_age(Duration::from_secs(121));
                    }
                    let state = self.shared.snapshot().state;
                    if state != PlaybackState::Playing && self.source_expired() {
                        let mut snapshot = self.shared.snapshot();
                        snapshot.source_expired = true;
                        snapshot.last_error = Some(PlaybackError::SourceExpired);
                        // Keep the paused source/position while the application
                        // obtains fresh access; expiry alone is not playback.
                        return;
                    }
                    if matches!(state, PlaybackState::Stopped | PlaybackState::Ended) {
                        self.start_pipeline(PlaybackState::Playing)
                    } else if matches!(
                        state,
                        PlaybackState::Ready
                            | PlaybackState::Paused
                            | PlaybackState::Loading
                            | PlaybackState::Playing
                    ) {
                        self.transition(gst::State::Playing, PlaybackState::Playing)
                    } else {
                        Err(PlaybackError::InvalidState)
                    }
                }
                Command::Pause => {
                    if let Some(restore) = &mut self.restore {
                        restore.autoplay = false;
                        return;
                    }
                    let state = self.shared.snapshot().state;
                    if matches!(
                        state,
                        PlaybackState::Playing | PlaybackState::Loading | PlaybackState::Paused
                    ) {
                        self.transition(gst::State::Paused, PlaybackState::Paused)
                    } else {
                        Err(PlaybackError::InvalidState)
                    }
                }
                Command::Stop => {
                    self.account_playing(false);
                    self.pending = None;
                    self.restore = None;
                    self.pipeline = None;
                    self.renderer = None;
                    if self.source.as_ref().is_some_and(|source| {
                        source.remote.is_some() || source.cached_file.is_some()
                    }) {
                        self.source = None;
                    }
                    let mut snapshot = self.shared.snapshot();
                    snapshot.state = PlaybackState::Stopped;
                    snapshot.source_kind = PlaybackSourceKind::None;
                    snapshot.source_expired = false;
                    snapshot.position = Some(Duration::ZERO);
                    snapshot.seekable = false;
                    snapshot.last_error = None;
                    snapshot.transitions_active = false;
                    Ok(())
                }
                Command::Volume(volume) => {
                    if let Some(pipeline) = &self.pipeline {
                        pipeline.element.set_property("volume", volume);
                    }
                    if let Some(renderer) = &self.renderer {
                        renderer.volume(volume);
                    }
                    let mut snapshot = self.shared.snapshot();
                    snapshot.volume = volume;
                    if snapshot.state != PlaybackState::Error {
                        snapshot.last_error = None;
                    }
                    Ok(())
                }
                Command::Seek(position, generation) => {
                    if generation
                        .is_some_and(|generation| generation != self.shared.snapshot().generation)
                    {
                        return;
                    }
                    if let Some(restore) = &mut self.restore {
                        restore.position = Some(position);
                        restore.user_seek = true;
                        return;
                    }
                    self.seek(position)
                }
                Command::Renew(source, position, autoplay) => {
                    if self.shared.snapshot().generation == 0 {
                        return;
                    }
                    self.account_playing(false);
                    self.pipeline = None;
                    self.renderer = None;
                    self.overlap = None;
                    self.pending = None;
                    self.source = Some(source);
                    self.source_played = false;
                    #[cfg(test)]
                    {
                        self.test_age = Duration::ZERO;
                    }
                    self.restore = Some(SourceRestore {
                        position,
                        autoplay,
                        user_seek: false,
                    });
                    {
                        let mut snapshot = self.shared.snapshot();
                        snapshot.source_revision = snapshot.source_revision.saturating_add(1);
                        // The replacement acknowledgement and Loading are one
                        // observation: an old Paused state must not look like
                        // a completed renewal while playbin is being rebuilt.
                        snapshot.state = PlaybackState::Loading;
                        snapshot.source_expired = false;
                        snapshot.transitions_active = false;
                        snapshot.last_error = None;
                    }
                    self.start_pipeline(PlaybackState::Ready)
                }
                Command::Stage(generation, staged) => {
                    let active_generation = self.shared.snapshot().generation;
                    if generation == active_generation
                        && let Some(renderer) = &mut self.renderer
                    {
                        renderer.stage(staged);
                    }
                    Ok(())
                }
                #[cfg(test)]
                Command::AdvanceSourceAge(age) => {
                    self.advance_source_age(age);
                    Ok(())
                }
                #[cfg(test)]
                Command::ExpireNextResume => {
                    self.expire_next_resume = true;
                    Ok(())
                }
            };
        if let Err(error) = result {
            if matches!(
                error,
                PlaybackError::InvalidState
                    | PlaybackError::InvalidSeek
                    | PlaybackError::NotSeekable
                    | PlaybackError::SeekFailed
            ) {
                let mut snapshot = self.shared.snapshot();
                if snapshot.state != PlaybackState::Error {
                    snapshot.last_error = Some(error);
                }
            } else {
                self.fail(error);
            }
        }
    }

    fn start_pipeline(&mut self, result: PlaybackState) -> Result<(), PlaybackError> {
        self.pipeline = None;
        self.renderer = None;
        self.pending = None;
        // A queued cached result can be retired between GTK admission and
        // this worker. Use an already admitted fallback, or ask the ordinary
        // application resolution worker for one without opening retired data.
        self.source = self
            .source
            .take()
            .map(PlaybackSource::admit_cache_or_online);
        let source = self.source.as_ref().ok_or(PlaybackError::InvalidState)?;
        if source.cache_needs_online_resolution() {
            return Err(PlaybackError::CachedSourceUnavailable);
        }
        // Native decoder/debug messages can contain private resource or tag
        // data. Keep the existing service-source redaction for cached media too.
        if source.remote.is_some() || source.cached_file.is_some() {
            gst::log::set_threshold_from_string("0", true);
            gst::log::remove_default_log_function();
        }
        let target = if result == PlaybackState::Playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        let volume = self.shared.snapshot().volume;
        if let Some(overlap) = self.overlap
            && (source.is_cached() || cfg!(test) && source.remote.is_none())
            && let Ok(renderer) =
                renderer::Renderer::new(source.clone(), self.output, volume, overlap)
            && renderer.transition(target).is_ok()
        {
            self.renderer = Some(renderer);
            let mut snapshot = self.shared.snapshot();
            snapshot.transitions_active = true;
            snapshot.source_kind = if source.is_cached() {
                PlaybackSourceKind::CachedFile
            } else {
                PlaybackSourceKind::LocalFile
            };
            self.pending = Some(Pending {
                target,
                result,
                started: Instant::now(),
            });
            return Ok(());
        }
        let uri = if let Some(remote) = &source.remote {
            if remote.is_expired() {
                return Err(PlaybackError::SourceExpired);
            }
            remote.uri.clone()
        } else {
            Zeroizing::new(
                gst::glib::filename_to_uri(&source.path, None)
                    .map_err(|_| PlaybackError::SourceUnavailable)?
                    .to_string(),
            )
        };
        let element = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|_| PlaybackError::Pipeline)?;
        let bus = element.bus().ok_or(PlaybackError::Pipeline)?;
        // Audio-only: local media must never create an unrequested video window.
        element.set_property_from_str("flags", "audio+soft-volume");
        let transport_refused = if let Some(remote) = &source.remote {
            Some(remote::guard_pipeline(&element, remote.clone())?)
        } else if source.cached_file.is_some() {
            Some(remote::guard_cached_pipeline(&element, uri.as_str())?)
        } else {
            None
        };
        element.set_property("uri", uri.as_str());
        element.set_property("volume", volume);
        if self.output == PlaybackOutput::Fakesink {
            let sink = gst::ElementFactory::make("fakesink")
                .property("sync", true)
                .build()
                .map_err(|_| PlaybackError::Pipeline)?;
            element.set_property("audio-sink", &sink);
        }
        #[cfg(test)]
        self.shared
            .pipelines
            .lock()
            .unwrap()
            .push(element.downgrade());
        let source_kind = if source.remote.is_some() {
            PlaybackSourceKind::RemoteHttps
        } else if source.cached_file.is_some() {
            PlaybackSourceKind::CachedFile
        } else {
            PlaybackSourceKind::LocalFile
        };
        self.pipeline = Some(ActivePipeline {
            element,
            bus,
            transport_refused,
        });
        self.shared.snapshot().source_kind = source_kind;
        self.transition(target, result)
    }

    fn transition(
        &mut self,
        target: gst::State,
        result: PlaybackState,
    ) -> Result<(), PlaybackError> {
        // Stop counting before potentially blocking native transition work;
        // resume only after a poll confirms the requested Playing state.
        self.account_playing(false);
        self.pending = Some(Pending {
            target,
            result,
            started: Instant::now(),
        });
        if let Some(renderer) = &self.renderer {
            renderer.transition(target)?;
        } else {
            let pipeline = self.pipeline.as_ref().ok_or(PlaybackError::InvalidState)?;
            if pipeline.element.set_state(target).is_err() {
                if let Some(refused) = &pipeline.transport_refused {
                    if refused.load(Ordering::Acquire) {
                        return Err(self.transport_refusal_error());
                    }
                    // A synchronous native refusal can post its structured error
                    // before set_state returns. Retain only a documented numeric
                    // HTTP status before dropping that failed pipeline.
                    for _ in 0..64 {
                        let Some(message) = pipeline.bus.pop() else {
                            break;
                        };
                        if let gst::MessageView::Error(error) = message.view()
                            && let Some(status) = remote::error_http_status(error)
                        {
                            return Err(PlaybackError::RemoteHttp(status));
                        }
                    }
                }
                return Err(PlaybackError::StateChange);
            }
        }
        let mut snapshot = self.shared.snapshot();
        snapshot.state = PlaybackState::Loading;
        snapshot.last_error = None;
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.remote.is_some())
            && self.source_expired()
        {
            return Err(PlaybackError::SourceExpired);
        }
        self.seek_native(position, true)
    }

    fn seek_native(
        &mut self,
        position: Duration,
        acknowledge_user: bool,
    ) -> Result<(), PlaybackError> {
        let snapshot = self.shared.snapshot().clone();
        if !matches!(
            snapshot.state,
            PlaybackState::Ready | PlaybackState::Paused | PlaybackState::Playing
        ) {
            return Err(PlaybackError::InvalidState);
        }
        if !snapshot.seekable {
            return Err(PlaybackError::NotSeekable);
        }
        if snapshot
            .duration
            .is_some_and(|duration| position >= duration)
        {
            return Err(PlaybackError::InvalidSeek);
        }
        self.account_playing(false);
        if let Some(renderer) = &mut self.renderer {
            let target = if snapshot.state == PlaybackState::Playing {
                gst::State::Playing
            } else {
                gst::State::Paused
            };
            renderer.seek(position, snapshot.playing_time, target)?;
            self.pending = Some(Pending {
                target,
                result: snapshot.state,
                started: Instant::now(),
            });
            self.shared.snapshot().state = PlaybackState::Loading;
        } else {
            let pipeline = self.pipeline.as_ref().ok_or(PlaybackError::InvalidState)?;
            pipeline
                .element
                .seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                    gst::ClockTime::from_nseconds(position.as_nanos() as u64),
                )
                .map_err(|_| PlaybackError::SeekFailed)?;
        }
        // Observation only: publish after the existing native seek has accepted
        // the command. Do not infer completion from queue admission or from an
        // old clock value which happens to be near the requested position.
        let mut snapshot = self.shared.snapshot();
        if acknowledge_user {
            snapshot.seek_serial = snapshot.seek_serial.saturating_add(1);
            snapshot.seek_position = Some(position);
        }
        snapshot.position = Some(position);
        snapshot.last_error = None;
        Ok(())
    }

    fn poll(&mut self) {
        {
            let expired = self.source_expired();
            let mut snapshot = self.shared.snapshot();
            snapshot.source_expired =
                expired || snapshot.last_error == Some(PlaybackError::SourceExpired);
        }
        if self.renderer.is_some() {
            self.poll_renderer();
            return;
        }
        let mut eos = false;
        let mut failure = None;
        if let Some(pipeline) = &self.pipeline {
            if pipeline
                .transport_refused
                .as_ref()
                .is_some_and(|refused| refused.load(Ordering::Acquire))
            {
                self.fail(self.transport_refusal_error());
                return;
            }
            for _ in 0..64 {
                let Some(message) = pipeline.bus.pop() else {
                    break;
                };
                match message.view() {
                    gst::MessageView::Error(error) => {
                        failure = Some(
                            if pipeline
                                .transport_refused
                                .as_ref()
                                .is_some_and(|refused| refused.load(Ordering::Acquire))
                            {
                                self.transport_refusal_error()
                            } else if pipeline.transport_refused.is_some() {
                                remote::error_http_status(error)
                                    .map(PlaybackError::RemoteHttp)
                                    .unwrap_or(PlaybackError::Playback)
                            } else {
                                PlaybackError::Playback
                            },
                        );
                        break;
                    }
                    gst::MessageView::Eos(_) => {
                        eos = true;
                        break;
                    }
                    gst::MessageView::Redirect(_) if pipeline.transport_refused.is_some() => {
                        failure = Some(PlaybackError::SourcePolicy);
                        break;
                    }
                    gst::MessageView::Element(message)
                        if pipeline.transport_refused.is_some()
                            && message.structure().is_some_and(|structure| {
                                structure.name() == "redirect"
                                    || structure.has_field("new-location")
                            }) =>
                    {
                        failure = Some(PlaybackError::SourcePolicy);
                        break;
                    }
                    _ => {}
                }
            }
        }
        if let Some(error) = failure {
            self.fail(error);
            return;
        }
        if eos {
            self.finish_eos();
            return;
        }
        let Some(pipeline) = &self.pipeline else {
            return;
        };
        let mut completed_state = None;
        // Query the existing pipeline, including after seek/buffering where the
        // public transport state can still be Playing. No media-position delta
        // or main-context elapsed interval establishes listening time.
        let (result, current, _) = pipeline.element.state(gst::ClockTime::ZERO);
        if let Some(pending) = &self.pending {
            if result.is_err() {
                self.fail(PlaybackError::StateChange);
                return;
            }
            if current == pending.target {
                completed_state = Some(pending.result);
                self.pending = None;
            } else if pending.started.elapsed() > TRANSITION_TIMEOUT {
                self.fail(PlaybackError::Timeout);
                return;
            }
        }
        let mut seeking = gst::query::Seeking::new(gst::Format::Time);
        let seekable = pipeline.element.query(&mut seeking) && seeking.result().0;
        let position = pipeline
            .element
            .query_position::<gst::ClockTime>()
            .map(|value| Duration::from_nanos(value.nseconds()));
        let duration = pipeline
            .element
            .query_duration::<gst::ClockTime>()
            .map(|value| Duration::from_nanos(value.nseconds()));
        let mut snapshot = self.shared.snapshot();
        if let Some(state) = completed_state {
            snapshot.state = state;
        }
        snapshot.seekable = seekable;
        snapshot.position = position.or(snapshot.position);
        snapshot.duration = duration.or(snapshot.duration);
        let playing = snapshot.state == PlaybackState::Playing
            && result.is_ok()
            && current == gst::State::Playing;
        let cached_playing = playing && snapshot.source_kind == PlaybackSourceKind::CachedFile;
        drop(snapshot);
        if cached_playing && !self.source_played {
            crate::audio_cache::diagnostic::report(
                crate::audio_cache::diagnostic::Event::Hit,
                crate::audio_cache::diagnostic::Cause::Validated,
            );
        }
        self.source_played |= playing;
        self.account_playing(playing);
        if completed_state == Some(PlaybackState::Ready)
            && let Some(restore) = self.restore.take()
        {
            // An explicit user seek to zero still requires native acceptance
            // and its normal acknowledgement; only an internal zero restore
            // can omit a seek without creating a synthetic Seeked event.
            let target = restore
                .position
                .filter(|position| restore.user_seek || !position.is_zero());
            let restored = match target {
                Some(position) => self.seek_native(position, restore.user_seek),
                None => Ok(()),
            };
            match restored {
                Ok(()) if restore.autoplay => {
                    if let Err(error) = self.transition(gst::State::Playing, PlaybackState::Playing)
                    {
                        self.fail(error);
                    }
                }
                Ok(()) => {
                    self.shared.snapshot().state = PlaybackState::Paused;
                }
                Err(error) => {
                    // Never silently start from zero when the retained position
                    // cannot be restored. The next explicit Play is deliberate.
                    let mut snapshot = self.shared.snapshot();
                    snapshot.state = PlaybackState::Paused;
                    snapshot.last_error = Some(error);
                }
            }
        }
    }

    fn poll_renderer(&mut self) {
        let observation = match self.renderer.as_mut().expect("active renderer").poll() {
            Ok(observation) => observation,
            Err(error) => {
                self.fail(error);
                return;
            }
        };
        let mut snapshot = self.shared.snapshot();
        if let Some(pending) = &self.pending {
            if observation.state == pending.target {
                snapshot.state = pending.result;
                self.pending = None;
            } else if pending.started.elapsed() > TRANSITION_TIMEOUT {
                drop(snapshot);
                self.fail(PlaybackError::Timeout);
                return;
            }
        }
        if let Some(handoff) = observation.handoff {
            self.source = Some(handoff.source);
            snapshot.handoff = Some(handoff.id);
            snapshot.generation += 1;
            snapshot.source_revision = snapshot.source_revision.saturating_add(1);
            snapshot.source_expired = false;
            snapshot.last_error = None;
            snapshot.duration = None;
            self.source_played = false;
        }
        let playing = snapshot.state == PlaybackState::Playing;
        let cache_hit = playing
            && !self.source_played
            && snapshot.source_kind == PlaybackSourceKind::CachedFile;
        self.source_played |= playing;
        snapshot.position = Some(observation.position);
        snapshot.duration = observation.duration.or(snapshot.duration);
        snapshot.playing_time = observation.playing;
        snapshot.seekable = observation.seekable;
        drop(snapshot);
        if cache_hit {
            crate::audio_cache::diagnostic::report(
                crate::audio_cache::diagnostic::Event::Hit,
                crate::audio_cache::diagnostic::Cause::Validated,
            );
        }
        if observation.ended {
            self.finish_eos();
        }
    }

    fn finish_eos(&mut self) {
        self.account_playing(false);
        self.pending = None;
        self.restore = None;
        self.pipeline = None;
        self.renderer = None;
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.remote.is_some() || source.cached_file.is_some())
        {
            self.source = None;
        }
        let mut snapshot = self.shared.snapshot();
        snapshot.state = PlaybackState::Ended;
        snapshot.source_kind = PlaybackSourceKind::None;
        snapshot.source_expired = false;
        snapshot.position = snapshot.duration;
        snapshot.seekable = false;
        snapshot.transitions_active = false;
    }

    fn account_playing(&mut self, playing: bool) {
        if self.renderer.is_some() {
            return;
        }
        self.playing.observe(playing, Instant::now());
        self.shared.snapshot().playing_time = self.playing.total;
    }

    fn fail(&mut self, mut error: PlaybackError) {
        self.account_playing(false);
        let had_renderer = self.renderer.take().is_some();
        if had_renderer {
            self.shared.snapshot().transitions_active = false;
        }
        if had_renderer && !self.source_played {
            self.overlap = None;
            let desired = self
                .pending
                .as_ref()
                .map_or(PlaybackState::Ready, |pending| pending.result);
            match self.start_pipeline(desired) {
                Ok(()) => return,
                Err(failure) => error = failure,
            }
        }
        if error == PlaybackError::SourceExpired
            && self.shared.snapshot().state == PlaybackState::Paused
        {
            self.pending = None;
            self.pipeline = None;
            let mut snapshot = self.shared.snapshot();
            snapshot.source_expired = true;
            snapshot.last_error = None;
            return;
        }
        // Fresh local-first hits intentionally have no eagerly resolved CDN
        // fallback. Signal only a pre-Playing failure: after audible progress
        // we must preserve Wave's actual listening ledger and normal errors.
        if !self.source_played
            && self.source.as_ref().is_some_and(|source| {
                source.cached_file.is_some() && source.cache_fallback.is_none()
            })
        {
            crate::audio_cache::diagnostic::report(
                crate::audio_cache::diagnostic::Event::Stale,
                if error == PlaybackError::CachedSourceUnavailable {
                    crate::audio_cache::diagnostic::Cause::AdmissionRevoked
                } else {
                    crate::audio_cache::diagnostic::Cause::Decode
                },
            );
            error = PlaybackError::CachedSourceUnavailable;
        }
        // A corrupt/unsupported cache body may fail only when the native
        // decoder inspects it. Retry once with the independently admitted
        // online source before any actual Playing, within this same worker.
        // Never reset Wave's measured Playing ledger after audible progress.
        if !self.source_played
            && let Some(fallback) = self
                .source
                .as_mut()
                .and_then(|source| source.cache_fallback.take())
        {
            let desired = self
                .pending
                .as_ref()
                .map_or(PlaybackState::Ready, |pending| pending.result);
            self.source = Some(PlaybackSource::remote(fallback));
            crate::audio_cache::diagnostic::report(
                crate::audio_cache::diagnostic::Event::Stale,
                crate::audio_cache::diagnostic::Cause::Decode,
            );
            match self.start_pipeline(desired) {
                Ok(()) => return,
                Err(failure) => error = failure,
            }
        }
        self.pending = None;
        self.restore = None;
        self.pipeline = None;
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.remote.is_some() || source.cached_file.is_some())
        {
            self.source = None;
        }
        let mut snapshot = self.shared.snapshot();
        snapshot.state = PlaybackState::Error;
        snapshot.source_kind = PlaybackSourceKind::None;
        snapshot.last_error = Some(error);
        snapshot.source_expired = error == PlaybackError::SourceExpired;
        snapshot.seekable = false;
        snapshot.transitions_active = false;
    }
}

/// Original synthetic WAV media, generated only for explicit developer checks.
/// The owned temporary file is private and is removed when this guard is dropped.
pub struct DiagnosticMedia {
    source: PlaybackSource,
}

impl fmt::Debug for DiagnosticMedia {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DiagnosticMedia([generated local WAV])")
    }
}

impl DiagnosticMedia {
    /// Generate a quiet 440 Hz mono PCM WAV; no service content is involved.
    pub fn create(duration: Duration) -> Result<Self, PlaybackError> {
        if duration < Duration::from_millis(50) || duration > Duration::from_secs(30) {
            return Err(PlaybackError::DiagnosticMedia);
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| PlaybackError::DiagnosticMedia)?
            .as_nanos();
        let mut opened = None;
        for _ in 0..8 {
            let path = std::env::temp_dir().join(format!(
                "karin-generated-{}-{nonce}-{}.wav",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(file) => {
                    opened = Some((path, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(PlaybackError::DiagnosticMedia),
            }
        }
        let (path, file) = opened.ok_or(PlaybackError::DiagnosticMedia)?;
        let mut file = std::io::BufWriter::new(file);
        let source = PlaybackSource {
            path,
            remote: None,
            cached_file: None,
            cache_admission: None,
            cache_fallback: None,
        };
        let guard = Self { source };
        let sample_rate = DIAGNOSTIC_WAV_RATE;
        let samples = (duration.as_nanos() * sample_rate as u128 / 1_000_000_000) as u32;
        let data_len = samples * 2;
        let write = (|| -> std::io::Result<()> {
            file.write_all(b"RIFF")?;
            file.write_all(&(36 + data_len).to_le_bytes())?;
            file.write_all(b"WAVEfmt ")?;
            file.write_all(&16_u32.to_le_bytes())?;
            file.write_all(&1_u16.to_le_bytes())?;
            file.write_all(&1_u16.to_le_bytes())?;
            file.write_all(&sample_rate.to_le_bytes())?;
            file.write_all(&(sample_rate * 2).to_le_bytes())?;
            file.write_all(&2_u16.to_le_bytes())?;
            file.write_all(&16_u16.to_le_bytes())?;
            file.write_all(b"data")?;
            file.write_all(&data_len.to_le_bytes())?;
            for sample in 0..samples {
                let wave =
                    (sample as f64 * 440.0 * std::f64::consts::TAU / sample_rate as f64).sin();
                let pcm = (wave * 0.03 * i16::MAX as f64) as i16;
                file.write_all(&pcm.to_le_bytes())?;
            }
            file.flush()
        })();
        write.map_err(|_| PlaybackError::DiagnosticMedia)?;
        Ok(guard)
    }

    pub fn source(&self) -> PlaybackSource {
        self.source.clone()
    }
}

impl Drop for DiagnosticMedia {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.source.path);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackReport;

impl fmt::Display for PlaybackReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Generated local WAV playback passed through playbin/fakesink: prepare, play, pause, resume, volume, seek, stop, EOS and worker cleanup. This is not Yandex Music playback.")
    }
}

fn wait_for(
    controller: &PlaybackController,
    predicate: impl Fn(&PlaybackSnapshot) -> bool,
) -> Result<PlaybackSnapshot, PlaybackError> {
    let deadline = Instant::now() + TRANSITION_TIMEOUT + Duration::from_secs(1);
    loop {
        let snapshot = controller.snapshot();
        if predicate(&snapshot) {
            return Ok(snapshot);
        }
        if snapshot.state == PlaybackState::Error {
            return Err(snapshot.last_error.unwrap_or(PlaybackError::Playback));
        }
        if Instant::now() >= deadline {
            return Err(PlaybackError::Timeout);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn wait_for_shutdown(controller: &PlaybackController) -> Result<(), PlaybackError> {
    let deadline = Instant::now() + TRANSITION_TIMEOUT + Duration::from_secs(1);
    while controller.snapshot().worker_running {
        if Instant::now() >= deadline {
            return Err(PlaybackError::Timeout);
        }
        thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

/// Exercise the same real controller used by developer GTK controls, silently.
/// This bounded diagnostic blocks its caller; GTK must run it on a worker.
pub fn run_self_test() -> Result<PlaybackReport, PlaybackError> {
    let media = DiagnosticMedia::create(Duration::from_secs(2))?;
    let controller = PlaybackController::new(PlaybackOutput::Fakesink)?;
    let result = (|| {
        controller.prepare(media.source())?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Ready && snapshot.seekable
        })?;
        controller.set_volume(0.25)?;
        controller.play()?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
                && snapshot
                    .position
                    .is_some_and(|position| position >= Duration::from_millis(80))
        })?;
        controller.pause()?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Paused
        })?;
        controller.seek(Duration::from_millis(500))?;
        wait_for(&controller, |snapshot| {
            snapshot
                .position
                .is_some_and(|position| position >= Duration::from_millis(450))
        })?;
        controller.resume()?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
        })?;
        controller.stop()?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Stopped
        })?;
        controller.play()?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing && snapshot.seekable
        })?;
        controller.seek(Duration::from_millis(1800))?;
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Ended
        })?;
        Ok(PlaybackReport)
    })();
    controller.shutdown();
    let cleanup = wait_for_shutdown(&controller);
    result.and(cleanup.map(|()| PlaybackReport))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> PlaybackController {
        PlaybackController::new(PlaybackOutput::Fakesink).expect("worker starts")
    }

    fn shutdown(controller: &PlaybackController) {
        controller.shutdown();
        wait_for_shutdown(controller).expect("worker cleaned up in time");
        assert!(
            controller
                .handle
                .shared
                .pipelines
                .lock()
                .unwrap()
                .iter()
                .all(|pipeline| pipeline.upgrade().is_none()),
            "all playback objects released"
        );
    }

    fn prepare(controller: &PlaybackController, media: &DiagnosticMedia) -> PlaybackSnapshot {
        let generation = controller.snapshot().generation;
        controller.prepare(media.source()).expect("prepare queued");
        // An enqueue receipt is not a completion: an earlier Error snapshot may
        // remain visible until the worker accepts this replacement source.
        let deadline = Instant::now() + Duration::from_secs(6);
        while controller.snapshot().generation == generation {
            assert!(Instant::now() < deadline, "new preparation accepted");
            thread::sleep(POLL_INTERVAL);
        }
        wait_for(controller, |snapshot| {
            snapshot.state == PlaybackState::Ready && snapshot.seekable
        })
        .expect("real WAV prerolls and supports seek")
    }

    #[test]
    fn playing_clock_admits_only_confirmed_intervals_and_saturates() {
        let start = Instant::now();
        let mut clock = PlayingClock::default();
        clock.observe(false, start);
        clock.observe(true, start + Duration::from_secs(10));
        assert_eq!(clock.total, Duration::ZERO, "loading is not listening");
        clock.observe(true, start + Duration::from_secs(12));
        clock.observe(false, start + Duration::from_secs(13));
        assert_eq!(clock.total, Duration::from_secs(3));
        clock.observe(false, start + Duration::from_secs(100));
        assert_eq!(clock.total, Duration::from_secs(3));
        clock.observe(true, start + Duration::from_secs(110));
        clock.observe(false, start + Duration::from_secs(112));
        assert_eq!(clock.total, Duration::from_secs(5));
        // Terminal states, paused preroll and native seek waits all suspend the
        // same clock. No position or declared duration enters this contract.
        clock.observe(false, start + Duration::from_secs(500));
        assert_eq!(clock.total, Duration::from_secs(5));
        clock.total = Duration::MAX;
        clock.observe(true, start + Duration::from_secs(501));
        clock.observe(false, start + Duration::from_secs(502));
        assert_eq!(clock.total, Duration::MAX);
    }

    #[test]
    fn native_playing_time_excludes_pause_seek_and_terminal_waits_and_resets_on_prepare() {
        let media = DiagnosticMedia::create(Duration::from_secs(3)).unwrap();
        let controller = controller();
        let ready = prepare(&controller, &media);
        assert_eq!(ready.playing_time, Duration::ZERO);
        thread::sleep(Duration::from_millis(60));
        assert_eq!(controller.snapshot().playing_time, Duration::ZERO);
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
                && snapshot.playing_time >= Duration::from_millis(120)
        })
        .unwrap();
        controller.pause().unwrap();
        let paused = wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Paused
        })
        .unwrap();
        assert!(paused.playing_time > Duration::ZERO);
        thread::sleep(Duration::from_millis(160));
        assert_eq!(controller.snapshot().playing_time, paused.playing_time);
        controller.seek(Duration::from_millis(2650)).unwrap();
        let sought = wait_for(&controller, |snapshot| {
            snapshot.seek_serial > paused.seek_serial
                && snapshot
                    .position
                    .is_some_and(|position| position >= Duration::from_millis(2600))
        })
        .unwrap();
        assert_eq!(sought.playing_time, paused.playing_time);
        controller.resume().unwrap();
        let ended = wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Ended
        })
        .unwrap();
        assert!(ended.playing_time > paused.playing_time);
        assert!(
            ended.playing_time < Duration::from_secs(2),
            "a 2.65s seek must not be counted as listening: {:?}",
            ended.playing_time
        );
        thread::sleep(Duration::from_millis(100));
        assert_eq!(controller.snapshot().playing_time, ended.playing_time);
        let replaced = prepare(&controller, &media);
        assert_eq!(replaced.generation, ready.generation + 1);
        assert_eq!(replaced.playing_time, Duration::ZERO);
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
                && snapshot.playing_time >= Duration::from_millis(80)
        })
        .unwrap();
        controller.stop().unwrap();
        let stopped = wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Stopped
        })
        .unwrap();
        assert!(stopped.playing_time > Duration::ZERO);
        thread::sleep(Duration::from_millis(80));
        assert_eq!(controller.snapshot().playing_time, stopped.playing_time);
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing && snapshot.playing_time > stopped.playing_time
        })
        .unwrap();
        shutdown(&controller);
        let closed = controller.snapshot();
        assert_eq!(closed.generation, replaced.generation);
        assert!(closed.playing_time >= stopped.playing_time);
        thread::sleep(Duration::from_millis(60));
        assert_eq!(controller.snapshot().playing_time, closed.playing_time);
    }

    #[test]
    fn real_playback_path_completes_the_developer_self_test() {
        let report = run_self_test().expect("real player self-test passes");
        assert!(report.to_string().contains("playbin/fakesink"));
        assert!(report.to_string().contains("not Yandex Music playback"));
    }

    #[test]
    fn clocked_crossfade_pause_defers_handoff_and_preserves_the_playing_intro() {
        let first = DiagnosticMedia::create(Duration::from_millis(1600)).unwrap();
        let next = DiagnosticMedia::create(Duration::from_millis(1700)).unwrap();
        let controller = controller();
        controller
            .prepare_transitions(first.source(), Duration::from_millis(500))
            .unwrap();
        let ready = wait_for(&controller, |s| s.state == PlaybackState::Ready).unwrap();
        assert!(ready.transitions_active);
        controller
            .stage_transition(
                ready.generation,
                11,
                next.source(),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        controller.play().unwrap();
        wait_for(&controller, |s| {
            s.state == PlaybackState::Playing
                && s.position.is_some_and(|p| p >= Duration::from_millis(1200))
        })
        .unwrap();
        controller.pause().unwrap();
        let paused = wait_for(&controller, |s| s.state == PlaybackState::Paused).unwrap();
        assert_eq!(paused.handoff, None);
        thread::sleep(Duration::from_millis(130));
        assert_eq!(controller.snapshot().position, paused.position);
        assert_eq!(controller.snapshot().playing_time, paused.playing_time);
        controller.resume().unwrap();
        let active = wait_for(&controller, |s| s.handoff == Some(11)).unwrap();
        assert_eq!(active.generation, ready.generation + 1);
        assert!(active.position.unwrap() >= Duration::from_millis(499));
        assert_eq!(active.position, Some(active.playing_time));
        let final_state = wait_for(&controller, |s| s.state == PlaybackState::Ended).unwrap();
        assert_eq!(final_state.handoff, Some(11));
        shutdown(&controller);
    }

    #[test]
    fn seek_and_withdrawal_retire_staged_generations_without_advancing() {
        let first = DiagnosticMedia::create(Duration::from_millis(1200)).unwrap();
        let next = DiagnosticMedia::create(Duration::from_millis(820)).unwrap();
        let controller = controller();
        controller
            .prepare_transitions(first.source(), Duration::ZERO)
            .unwrap();
        let ready = wait_for(&controller, |s| {
            s.state == PlaybackState::Ready && s.seekable
        })
        .unwrap();
        let withdrawn = Arc::new(AtomicBool::new(true));
        controller
            .stage_transition(ready.generation, 12, next.source(), withdrawn.clone())
            .unwrap();
        controller.play().unwrap();
        wait_for(&controller, |s| {
            s.playing_time >= Duration::from_millis(120)
        })
        .unwrap();
        withdrawn.store(false, Ordering::Release);
        let seek_to = Duration::from_millis(530);
        controller
            .seek_generation(seek_to, ready.generation)
            .unwrap();
        wait_for(&controller, |s| {
            s.seek_position == Some(seek_to) && s.state == PlaybackState::Playing
        })
        .unwrap();
        let replacement = Arc::new(AtomicBool::new(true));
        controller
            .stage_transition(ready.generation, 13, next.source(), replacement.clone())
            .unwrap();
        // Cache/queue/account cancellation may withdraw the replacement
        // before native output claims it.
        replacement.store(false, Ordering::Release);
        controller
            .stage_transition(
                ready.generation + 1,
                14,
                next.source(),
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        let ended = wait_for(&controller, |s| s.state == PlaybackState::Ended).unwrap();
        assert_eq!(ended.generation, ready.generation);
        assert_eq!(ended.handoff, None);
        assert_eq!(ended.seek_serial, ready.seek_serial + 1);
        assert!(ended.playing_time < Duration::from_millis(1100));
        shutdown(&controller);
    }

    #[test]
    fn clocked_media_progresses_pauses_seeks_and_reaches_eos() {
        let media = DiagnosticMedia::create(Duration::from_millis(1100)).unwrap();
        let controller = controller();
        let ready = prepare(&controller, &media);
        assert!(ready.duration.unwrap() >= Duration::from_millis(1090));
        assert!(ready.duration.unwrap() <= Duration::from_millis(1110));
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
                && snapshot
                    .position
                    .is_some_and(|position| position >= Duration::from_millis(100))
        })
        .unwrap();
        controller.pause().unwrap();
        let paused = wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Paused
        })
        .unwrap();
        thread::sleep(Duration::from_millis(130));
        let still_paused = controller.snapshot();
        assert_eq!(still_paused.state, PlaybackState::Paused);
        assert!(
            still_paused
                .position
                .unwrap()
                .abs_diff(paused.position.unwrap())
                < Duration::from_millis(25)
        );
        controller.seek(Duration::from_millis(750)).unwrap();
        wait_for(&controller, |snapshot| {
            snapshot
                .position
                .is_some_and(|position| position >= Duration::from_millis(700))
        })
        .unwrap();
        controller.resume().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Ended
        })
        .unwrap();
        assert_eq!(
            controller.snapshot().position,
            controller.snapshot().duration
        );
        assert!(
            controller
                .handle
                .shared
                .pipelines
                .lock()
                .unwrap()
                .iter()
                .all(|pipeline| pipeline.upgrade().is_none())
        );
        shutdown(&controller);
    }

    #[test]
    fn native_seek_observation_advances_only_for_successful_seeks_across_sources() {
        let first = DiagnosticMedia::create(Duration::from_secs(2)).unwrap();
        let second = DiagnosticMedia::create(Duration::from_secs(1)).unwrap();
        let controller = controller();
        assert_eq!(controller.snapshot().seek_serial, 0);
        assert_eq!(controller.snapshot().seek_position, None);

        // Public acceptance only enqueues this inapplicable command. The worker
        // rejects it, so a caller must not interpret that receipt as Seeked.
        controller.seek(Duration::from_millis(50)).unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.last_error == Some(PlaybackError::InvalidState)
        })
        .unwrap();
        assert_eq!(controller.snapshot().seek_serial, 0);
        assert_eq!(controller.snapshot().seek_position, None);

        let ready = prepare(&controller, &first);
        let generation = ready.generation;
        assert_eq!(ready.seek_serial, 0);
        let target = Duration::from_millis(50);
        assert!(ready.position.unwrap_or_default().abs_diff(target) < Duration::from_millis(250));
        controller.seek(target).unwrap();
        let accepted = wait_for(&controller, |snapshot| {
            snapshot.seek_serial == 1
                && snapshot.seek_position == Some(target)
                && snapshot
                    .position
                    .is_some_and(|position| position.abs_diff(target) < Duration::from_millis(20))
        })
        .unwrap();
        assert_eq!(accepted.generation, generation);
        assert_eq!(accepted.state, PlaybackState::Ready);
        assert!(accepted.last_error.is_none());

        // A non-seek command is a deterministic worker barrier: later polls and
        // volume application must not repeatedly acknowledge the same seek.
        controller.set_volume(0.37).unwrap();
        wait_for(&controller, |snapshot| snapshot.volume == 0.37).unwrap();
        assert_eq!(controller.snapshot().seek_serial, 1);
        assert_eq!(controller.snapshot().seek_position, Some(target));
        controller.seek(Duration::from_secs(3)).unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.last_error == Some(PlaybackError::InvalidSeek)
        })
        .unwrap();
        assert_eq!(controller.snapshot().seek_serial, 1);
        assert_eq!(controller.snapshot().seek_position, Some(target));

        controller.stop().unwrap();
        let stopped = wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Stopped
        })
        .unwrap();
        assert_eq!(stopped.seek_serial, 1);
        assert_eq!(stopped.seek_position, Some(target));
        controller.seek(Duration::from_millis(75)).unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.last_error == Some(PlaybackError::InvalidState)
        })
        .unwrap();
        assert_eq!(controller.snapshot().seek_serial, 1);
        let replaced = prepare(&controller, &second);
        assert_eq!(replaced.generation, generation + 1);
        assert_eq!(replaced.seek_serial, 1);
        assert_eq!(replaced.seek_position, Some(target));
        assert!(replaced.position.unwrap_or_default() < Duration::from_millis(20));
        let next_target = Duration::from_millis(75);
        controller.seek(next_target).unwrap();
        let second_ack = wait_for(&controller, |snapshot| {
            snapshot.seek_serial == 2
                && snapshot.seek_position == Some(next_target)
                && snapshot.position.is_some_and(|position| {
                    position.abs_diff(next_target) < Duration::from_millis(20)
                })
        })
        .unwrap();
        assert_eq!(second_ack.generation, replaced.generation);
        assert_eq!(
            controller.seek(Duration::MAX),
            Err(PlaybackError::InvalidSeek)
        );
        assert_eq!(controller.snapshot().seek_serial, 2);
        shutdown(&controller);
        assert_eq!(controller.snapshot().seek_serial, 2);
        assert_eq!(controller.snapshot().seek_position, Some(next_target));
    }

    #[test]
    fn volume_and_invalid_commands_are_bounded_without_poisoning_playback() {
        let controller = controller();
        for volume in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert_eq!(
                controller.set_volume(volume),
                Err(PlaybackError::InvalidVolume)
            );
        }
        assert_eq!(
            controller.seek(Duration::MAX),
            Err(PlaybackError::InvalidSeek)
        );
        controller.pause().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.last_error == Some(PlaybackError::InvalidState)
        })
        .unwrap();
        assert_eq!(controller.snapshot().state, PlaybackState::Idle);
        let media = DiagnosticMedia::create(Duration::from_secs(1)).unwrap();
        prepare(&controller, &media);
        controller.seek(Duration::from_secs(3)).unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.last_error == Some(PlaybackError::InvalidSeek)
        })
        .unwrap();
        assert_eq!(controller.snapshot().state, PlaybackState::Ready);
        controller.set_volume(0.0).unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.volume == 0.0 && snapshot.last_error.is_none()
        })
        .unwrap();
        controller.set_volume(1.0).unwrap();
        wait_for(&controller, |snapshot| snapshot.volume == 1.0).unwrap();
        let pipeline = controller.handle.shared.pipelines.lock().unwrap()[0]
            .upgrade()
            .unwrap();
        assert_eq!(pipeline.property::<f64>("volume"), 1.0);
        drop(pipeline);
        shutdown(&controller);
    }

    #[test]
    fn decode_failure_is_sanitized_releases_pipeline_and_allows_retry() {
        let media = DiagnosticMedia::create(Duration::from_millis(800)).unwrap();
        fs::write(&media.source.path, b"not a supported media format").unwrap();
        let controller = controller();
        controller.prepare(media.source()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while controller.snapshot().state != PlaybackState::Error {
            assert!(Instant::now() < deadline, "decode error reported");
            thread::sleep(POLL_INTERVAL);
        }
        let snapshot = controller.snapshot();
        assert!(matches!(
            snapshot.last_error,
            Some(PlaybackError::Playback | PlaybackError::StateChange)
        ));
        let fatal_error = snapshot.last_error;
        // Adjusting volume or rejecting an inapplicable command must not hide
        // the decoder failure while the controller remains in Error.
        controller.pause().unwrap();
        controller.set_volume(0.3).unwrap();
        let volume_deadline = Instant::now() + Duration::from_secs(6);
        while controller.snapshot().volume != 0.3 {
            assert!(Instant::now() < volume_deadline, "volume command applied");
            thread::sleep(POLL_INTERVAL);
        }
        let after_volume = controller.snapshot();
        assert_eq!(after_volume.state, PlaybackState::Error);
        assert_eq!(after_volume.last_error, fatal_error);
        assert!(
            !format!("{snapshot:?}").contains(&media.source.path.to_string_lossy().to_string())
        );
        assert!(
            controller
                .handle
                .shared
                .pipelines
                .lock()
                .unwrap()
                .iter()
                .all(|pipeline| pipeline.upgrade().is_none())
        );
        let good_media = DiagnosticMedia::create(Duration::from_millis(700)).unwrap();
        prepare(&controller, &good_media);
        assert!(controller.snapshot().last_error.is_none());
        shutdown(&controller);
    }

    #[test]
    fn stop_restart_and_source_replacement_release_old_pipelines() {
        let first = DiagnosticMedia::create(Duration::from_secs(2)).unwrap();
        let second = DiagnosticMedia::create(Duration::from_secs(1)).unwrap();
        let controller = controller();
        prepare(&controller, &first);
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
        })
        .unwrap();
        controller.stop().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Stopped
        })
        .unwrap();
        assert!(
            controller.handle.shared.pipelines.lock().unwrap()[0]
                .upgrade()
                .is_none()
        );
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
        })
        .unwrap();
        controller.prepare(second.source()).unwrap();
        let replaced = wait_for(&controller, |snapshot| {
            snapshot.generation == 2 && snapshot.state == PlaybackState::Ready
        })
        .unwrap();
        assert!(replaced.duration.unwrap() < Duration::from_millis(1010));
        assert!(
            controller.handle.shared.pipelines.lock().unwrap()[1]
                .upgrade()
                .is_none()
        );
        shutdown(&controller);
    }

    #[test]
    fn expired_player_transition_reports_timeout_and_releases_playbin() {
        gst::init().expect("GStreamer initializes");
        let media = DiagnosticMedia::create(Duration::from_secs(1)).unwrap();
        let element = gst::ElementFactory::make("playbin")
            .build()
            .expect("real playbin exists");
        let uri = gst::glib::filename_to_uri(&media.source.path, None).unwrap();
        element.set_property("uri", uri.as_str());
        element.set_state(gst::State::Ready).unwrap();
        assert_eq!(element.state(gst::ClockTime::ZERO).1, gst::State::Ready);
        let weak = element.downgrade();
        let bus = element.bus().expect("playbin has a bus");
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(PlaybackSnapshot {
                state: PlaybackState::Loading,
                ..PlaybackSnapshot::default()
            }),
            shutdown: AtomicBool::new(false),
            pipelines: Mutex::new(vec![weak.clone()]),
        });
        let mut worker = Worker {
            output: PlaybackOutput::Fakesink,
            shared: shared.clone(),
            overlap: None,
            renderer: None,
            playing: PlayingClock::default(),
            restore: None,
            source_played: false,
            test_age: Duration::ZERO,
            expire_next_resume: false,
            source: Some(media.source()),
            pipeline: Some(ActivePipeline {
                element,
                bus,
                transport_refused: None,
            }),
            // Paused was deliberately never requested: this real playbin stays
            // Ready, allowing the worker's own deadline path to be tested
            // without sleeping five seconds or depending on a stalled plugin.
            pending: Some(Pending {
                target: gst::State::Paused,
                result: PlaybackState::Ready,
                started: Instant::now() - TRANSITION_TIMEOUT - Duration::from_secs(1),
            }),
        };
        worker.poll();
        assert_eq!(shared.snapshot().state, PlaybackState::Error);
        assert_eq!(shared.snapshot().last_error, Some(PlaybackError::Timeout));
        assert!(worker.pending.is_none());
        assert!(worker.pipeline.is_none());
        assert!(weak.upgrade().is_none(), "timed-out playbin was released");
    }

    #[test]
    fn rapid_actions_apply_backpressure_and_shutdown_discards_pending_work() {
        let media = DiagnosticMedia::create(Duration::from_secs(2)).unwrap();
        let controller = controller();
        prepare(&controller, &media);
        let mut rejected = 0;
        for _ in 0..100 {
            for result in [
                controller.play(),
                controller.pause(),
                controller.stop(),
                controller.prepare(media.source()),
            ] {
                if result == Err(PlaybackError::QueueFull) {
                    rejected += 1;
                } else {
                    result.unwrap();
                }
            }
        }
        assert!(rejected > 0, "bounded queue applies actual backpressure");
        let started = Instant::now();
        controller.shutdown();
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "shutdown is a signal, never a join"
        );
        assert_eq!(controller.play(), Err(PlaybackError::ShuttingDown));
        shutdown(&controller);
    }

    #[test]
    fn dropping_the_final_handle_stops_an_active_pipeline() {
        let media = DiagnosticMedia::create(Duration::from_secs(3)).unwrap();
        let controller = controller();
        prepare(&controller, &media);
        controller.play().unwrap();
        wait_for(&controller, |snapshot| {
            snapshot.state == PlaybackState::Playing
        })
        .unwrap();
        let shared = controller.handle.shared.clone();
        let clone = controller.clone();
        drop(controller);
        assert!(!shared.shutdown.load(Ordering::Acquire));
        drop(clone);
        let deadline = Instant::now() + Duration::from_secs(6);
        while shared.snapshot().worker_running {
            assert!(Instant::now() < deadline, "last drop triggers cleanup");
            thread::sleep(POLL_INTERVAL);
        }
        assert!(
            shared
                .pipelines
                .lock()
                .unwrap()
                .iter()
                .all(|pipeline| pipeline.upgrade().is_none())
        );
    }

    #[test]
    fn diagnostic_files_are_private_owned_and_source_names_are_redacted() {
        use std::os::unix::fs::PermissionsExt;
        let media = DiagnosticMedia::create(Duration::from_millis(100)).unwrap();
        let path = media.source.path.clone();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!format!("{:?}", media.source()).contains(&path.to_string_lossy().to_string()));
        assert!(PlaybackSource::local_file(std::env::temp_dir()).is_err());
        assert!(PlaybackSource::local_file(path.with_extension("missing")).is_err());
        drop(media);
        assert!(!path.exists());
        assert!(DiagnosticMedia::create(Duration::MAX).is_err());
    }
}
