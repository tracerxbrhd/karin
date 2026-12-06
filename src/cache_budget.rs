// SPDX-License-Identifier: GPL-3.0-or-later
//! One worker-side disk budget for the application's typed cache stores.
//! Configuration is memory-only. Filesystem scans/eviction/reservations never
//! run on GTK. No store callback is called while the budget gate is held.
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use kore::cache_policy::budget::{
    Budget, Record, ReservationKind, ReservationTicket, Scan, check_disk_headroom,
};
pub use kore::cache_policy::budget::{BudgetError, Category};

const MIB: u64 = 1024 * 1024;
const MAX_SCAN: usize = 16_384;
const MAX_RECORD: u64 = 64 * MIB + 112 + 8192;
const MAX_AUDIO_RECORD: u64 = MAX_RECORD + crate::audio_cache::MAX_TRACK_METADATA;

type Result<T> = std::result::Result<T, BudgetError>;
pub struct CacheBudget {
    metadata: PathBuf,
    audio: PathBuf,
    state: Mutex<Budget<PathBuf>>,
    io: Mutex<()>,
    #[cfg(test)]
    available: Mutex<Option<(u64, u64)>>,
}
pub struct Reservation {
    budget: Arc<CacheBudget>,
    ticket: ReservationTicket,
}
impl CacheBudget {
    /// Does not create directories or touch the filesystem.
    pub fn new(
        metadata: PathBuf,
        audio: PathBuf,
        enabled: bool,
        limit: Option<u64>,
    ) -> Result<Arc<Self>> {
        if !valid_root(&metadata)
            || !valid_root(&audio)
            || metadata.starts_with(&audio)
            || audio.starts_with(&metadata)
        {
            return Err(BudgetError::InvalidInput);
        }
        Ok(Arc::new(Self {
            metadata,
            audio,
            state: Mutex::new(Budget::new(enabled, limit)?),
            io: Mutex::new(()),
            #[cfg(test)]
            available: Mutex::new(None),
        }))
    }
    /// Immediate admission fence; maintenance is deliberately separate.
    pub fn configure(&self, enabled: bool, limit: Option<u64>) -> Result<()> {
        self.state
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
            .configure(enabled, limit)
    }
    pub fn enabled(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.enabled())
    }
    pub fn generation(&self) -> u64 {
        self.state.lock().map_or(u64::MAX, |s| s.generation())
    }
    /// Reserve the entire bounded staging record, including its header. Slow
    /// network copies retain this ticket, not the coordinator's I/O mutex.
    pub fn reserve(
        self: &Arc<Self>,
        category: Category,
        path: &Path,
        upper: u64,
    ) -> Result<Reservation> {
        if upper == 0 || upper > MAX_RECORD || !self.record_path(category, path) {
            return Err(BudgetError::InvalidInput);
        }
        let _io = self.io.lock().map_err(|_| BudgetError::Unavailable)?;
        self.reserve_locked(category, path, upper, ReservationKind::New)
    }
    /// Reserve a whole audio response while protecting a completed target
    /// throughout the download. Replacement staging counts in full alongside
    /// the old record: if both cannot fit, keep the old data and skip this save.
    pub(crate) fn reserve_audio(self: &Arc<Self>, path: &Path, upper: u64) -> Result<Reservation> {
        if upper == 0 || upper > MAX_AUDIO_RECORD || !self.record_path(Category::Audio, path) {
            return Err(BudgetError::InvalidInput);
        }
        let _io = self.io.lock().map_err(|_| BudgetError::Unavailable)?;
        self.reserve_locked(Category::Audio, path, upper, ReservationKind::ReplaceAudio)
    }
    /// Opportunistic replacement of an existing audio HTTP sidecar. Reserve
    /// only its bounded temporary bytes, while retaining the completed record
    /// as an eviction-protected candidate for the lifetime of the ticket.
    /// Callers retain the ticket through publication and finish with the new
    /// sidecar's length, not the size of the whole audio record.
    pub(crate) fn reserve_update(
        self: &Arc<Self>,
        category: Category,
        path: &Path,
        upper: u64,
    ) -> Result<Reservation> {
        if category != Category::Audio
            || upper == 0
            || upper > 8192
            || !self.record_path(category, path)
        {
            return Err(BudgetError::InvalidInput);
        }
        let _io = self.io.try_lock().map_err(|_| BudgetError::Unavailable)?;
        self.reserve_locked(category, path, upper, ReservationKind::UpdateSidecar)
    }

    /// Return the policy bytes temporarily withdrawn from an existing audio
    /// record. This can settle a clean network fence during Disable. It cannot
    /// create a media record or evict another download to restore the sidecar.
    pub(crate) fn reserve_sidecar_restore(
        self: &Arc<Self>,
        path: &Path,
        upper: u64,
    ) -> Result<Option<Reservation>> {
        if upper == 0 || upper > 8192 || !self.record_path(Category::Audio, path) {
            return Err(BudgetError::InvalidInput);
        }
        let _io = match self.io.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(BudgetError::Unavailable),
        };
        // A retiring reservation can drop without this I/O gate. Sample it
        // before checking quota so a temporary Limit can still be retried.
        let competing = self
            .state
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
            .has_pending();
        match self.reserve_locked(
            Category::Audio,
            path,
            upper,
            ReservationKind::RestoreSidecar,
        ) {
            Err(BudgetError::Limit) if competing => Ok(None),
            result => result.map(Some),
        }
    }

    fn reserve_locked(
        self: &Arc<Self>,
        category: Category,
        path: &Path,
        upper: u64,
        kind: ReservationKind,
    ) -> Result<Reservation> {
        let plan = self
            .state
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
            .plan(path.to_owned(), category, upper, kind)?;
        self.disk_room(plan.reserved_bytes())?;
        let mut scan = self.scan()?;
        let prepared = plan.make_room(&mut scan, |record| self.remove_record(record))?;
        let ticket = self
            .state
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
            .admit(prepared)?;
        Ok(Reservation {
            budget: Arc::clone(self),
            ticket,
        })
    }

    /// Actual completed and recognized staging bytes; no invented Unlimited size.
    pub fn usage(&self) -> Result<crate::cache::CacheStats> {
        let _io = self.io.lock().map_err(|_| BudgetError::Unavailable)?;
        let scan = self.scan()?;
        Ok(crate::cache::CacheStats {
            bytes: scan.total()?,
            entries: scan.records.len(),
        })
    }
    pub fn trim(&self) -> Result<crate::cache::CacheStats> {
        let _io = self.io.lock().map_err(|_| BudgetError::Unavailable)?;
        let (limit, pending) = {
            let s = self.state.lock().map_err(|_| BudgetError::Unavailable)?;
            s.trim_snapshot()
        };
        let mut scan = self.scan()?;
        // A reduced quota cancels old reservations via generation. Their
        // bounded staging bytes are removed by owners, never by a second store.
        scan.evict(
            limit,
            0,
            |key| pending.contains(key),
            None,
            |record| self.remove_record(record),
        )?;
        Ok(crate::cache::CacheStats {
            bytes: scan.total()?,
            entries: scan.records.len(),
        })
    }
    pub fn touch(&self, path: &Path) -> Result<()> {
        if !self.record_path(Category::Audio, path) && !self.record_path(Category::Metadata, path) {
            return Err(BudgetError::InvalidInput);
        }
        let _io = self.io.lock().map_err(|_| BudgetError::Unavailable)?;
        self.touch_locked(path)
    }
    /// Opportunistic worker-side LRU bookkeeping for playback selection. Do not
    /// queue behind a metadata/artwork scan or trim just to refresh a timestamp.
    /// A later uncontended access can refresh the same shared LRU entry.
    /// This only avoids waiting for the coordinator; filesystem work still
    /// belongs on a worker, never on GTK or a GStreamer streaming callback.
    pub fn try_touch(&self, path: &Path) -> Result<bool> {
        if !self.record_path(Category::Audio, path) && !self.record_path(Category::Metadata, path) {
            return Err(BudgetError::InvalidInput);
        }
        let _io = match self.io.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(BudgetError::Unavailable),
        };
        self.touch_locked(path)?;
        Ok(true)
    }
    fn touch_locked(&self, path: &Path) -> Result<()> {
        if !self.safe_record(path)? {
            return Ok(());
        }
        match OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(path)
        {
            Ok(file) => file
                .set_times(fs::FileTimes::new().set_modified(SystemTime::now()))
                .map_err(|_| BudgetError::Unavailable),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(BudgetError::Unavailable),
        }
    }
    fn record_path(&self, category: Category, path: &Path) -> bool {
        if category == Category::Audio {
            path.strip_prefix(&self.audio).is_ok_and(|p| {
                let v = p.components().collect::<Vec<_>>();
                v.len() == 1 && hex_name(v[0].as_os_str().as_encoded_bytes(), 64)
            })
        } else {
            path.strip_prefix(self.metadata.join("v1")).is_ok_and(|p| {
                let v = p.components().collect::<Vec<_>>();
                v.len() == 2
                    && hex_name(v[0].as_os_str().as_encoded_bytes(), 64)
                    && v[1]
                        .as_os_str()
                        .as_encoded_bytes()
                        .strip_suffix(b".entry")
                        .is_some_and(|n| hex_name(n, 64))
            })
        }
    }
    fn safe_record(&self, path: &Path) -> Result<bool> {
        let root = if path.starts_with(&self.audio) {
            &self.audio
        } else {
            &self.metadata
        };
        if !safe_tree(root)? {
            return Ok(false);
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| BudgetError::InvalidInput)?;
        let mut parent = root.clone();
        for component in relative.parent().unwrap_or(Path::new("")).components() {
            parent.push(component);
            if !private_dir(&parent)? {
                return Ok(false);
            }
        }
        Ok(metadata(path)?.is_some_and(|m| private(&m)))
    }
    fn scan(&self) -> Result<Scan<PathBuf>> {
        let mut out = Scan {
            records: Vec::new(),
            staging: 0,
        };
        let mut visited = 0;
        if safe_tree(&self.metadata)? {
            let base = self.metadata.join("v1");
            if private_dir(&base)? {
                for scope in children(&base, &mut visited)? {
                    if !hex_name(scope.file_name().as_encoded_bytes(), 64)
                        || !private_dir(&scope.path())?
                    {
                        continue;
                    }
                    for entry in children(&scope.path(), &mut visited)? {
                        let path = entry.path();
                        let name = entry.file_name();
                        let Some(m) = metadata(&path)? else {
                            continue;
                        };
                        if !m.is_file() || !private(&m) || m.nlink() != 1 {
                            continue;
                        }
                        if name
                            .as_encoded_bytes()
                            .strip_prefix(b".tmp-")
                            .is_some_and(|n| hex_name(n, 32))
                        {
                            out.staging =
                                out.staging.checked_add(m.len()).ok_or(BudgetError::Limit)?;
                        } else if self.record_path(Category::Metadata, &path) {
                            let mut header = [0u8; 9];
                            let mut f = read_file(&path)?;
                            // Corrupt recognized cache records still occupy space;
                            // typed stores own integrity repair, budget owns size.
                            let _ = f.read_exact(&mut header);
                            out.records.push(Record {
                                key: path,
                                bytes: m.len(),
                                category: if header[8] == 7 {
                                    Category::Artwork
                                } else {
                                    Category::Metadata
                                },
                                modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            });
                        }
                    }
                }
            }
        }
        if safe_tree(&self.audio)? {
            for entry in children(&self.audio, &mut visited)? {
                let path = entry.path();
                let name = entry.file_name();
                let staging = name
                    .as_encoded_bytes()
                    .strip_prefix(b".part-")
                    .is_some_and(|n| hex_name(n, 32));
                if (!staging && !hex_name(name.as_encoded_bytes(), 64)) || !private_dir(&path)? {
                    continue;
                }
                let mut bytes = 0u64;
                let mut valid = true;
                let mut count = 0;
                for child in children(&path, &mut visited)? {
                    let name = child.file_name();
                    if name != "header" && name != "media.bin" && name != "http" {
                        valid = false;
                        break;
                    }
                    let Some(m) = metadata(&child.path())? else {
                        valid = false;
                        break;
                    };
                    if !m.is_file() || !private(&m) || m.nlink() != 1 {
                        valid = false;
                        break;
                    }
                    bytes = bytes.checked_add(m.len()).ok_or(BudgetError::Limit)?;
                    if name == "header" {
                        let description = crate::audio_cache::audio_description_size(&child.path())
                            .map_err(|_| BudgetError::Unavailable)?;
                        bytes = bytes.checked_add(description).ok_or(BudgetError::Limit)?;
                    }
                    count += 1;
                }
                if !valid {
                    return Err(BudgetError::Unavailable);
                }
                if staging {
                    out.staging = out.staging.checked_add(bytes).ok_or(BudgetError::Limit)?;
                } else if count != 0 {
                    out.records.push(Record {
                        modified: metadata(&path)?
                            .and_then(|m| m.modified().ok())
                            .unwrap_or(SystemTime::UNIX_EPOCH),
                        key: path,
                        bytes,
                        category: Category::Audio,
                    });
                }
            }
        }
        Ok(out)
    }
    fn remove_record(&self, record: &Record<PathBuf>) -> Result<()> {
        let path = &record.key;
        if !self.safe_record(path)? {
            return Err(BudgetError::Unavailable);
        }
        let result = if record.category == Category::Audio {
            // Never recurse: unexpected children are preserved and fail closed.
            (|| {
                for name in ["header", "media.bin", "http"] {
                    match fs::remove_file(path.join(name)) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                    }
                }
                fs::remove_dir(path)
            })()
        } else {
            fs::remove_file(path)
        };
        match result {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(BudgetError::Unavailable),
        }
    }
    fn disk_room(&self, reserved: u64) -> Result<()> {
        #[cfg(test)]
        if let Some((available, capacity)) = *self
            .available
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
        {
            return check_disk_headroom(available, capacity, reserved);
        }
        for root in [&self.metadata, &self.audio] {
            safe_tree(root)?;
            let mut path = root.as_path();
            while !path.exists() {
                path = path.parent().ok_or(BudgetError::Unavailable)?;
            }
            let stat = rustix::fs::statvfs(path).map_err(|_| BudgetError::Unavailable)?;
            check_disk_headroom(
                stat.f_bavail.saturating_mul(stat.f_frsize),
                stat.f_blocks.saturating_mul(stat.f_frsize),
                reserved,
            )?;
        }
        Ok(())
    }
}
impl Reservation {
    pub fn finish(self, actual: u64) -> Result<()> {
        self.validate(actual)
    }
    /// Check publication without releasing target protection. Atomic audio
    /// replacement retains this ticket through final fences and rollback.
    pub(crate) fn validate(&self, actual: u64) -> Result<()> {
        let _io = self
            .budget
            .io
            .lock()
            .map_err(|_| BudgetError::Unavailable)?;
        self.validate_locked(actual)
    }

    pub(crate) fn try_validate(&self, actual: u64) -> Result<bool> {
        let _io = match self.budget.io.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(BudgetError::Unavailable),
        };
        self.validate_locked(actual).map(|()| true)
    }

    fn validate_locked(&self, actual: u64) -> Result<()> {
        self.ticket.check_size(actual)?;
        self.budget
            .state
            .lock()
            .map_err(|_| BudgetError::Unavailable)?
            .validate(&self.ticket)
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if let Ok(mut s) = self.budget.state.lock() {
            s.release(&self.ticket);
        }
    }
}
fn valid_root(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}
fn hex_name(name: &[u8], length: usize) -> bool {
    name.len() == length
        && name
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}
fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(BudgetError::Unavailable),
    }
}
fn private(m: &fs::Metadata) -> bool {
    m.uid() == rustix::process::geteuid().as_raw()
        && m.mode() & 0o077 == 0
        && !m.file_type().is_symlink()
}
fn private_dir(path: &Path) -> Result<bool> {
    Ok(metadata(path)?.is_some_and(|m| m.is_dir() && private(&m)))
}
fn safe_tree(path: &Path) -> Result<bool> {
    // Ancestors need not be private (/tmp), but must never be symbolic links.
    for ancestor in path.ancestors() {
        if let Some(m) = metadata(ancestor)?
            && (!m.is_dir() || m.file_type().is_symlink())
        {
            return Err(BudgetError::Unavailable);
        }
    }
    private_dir(path)
}
fn read_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|_| BudgetError::Unavailable)
}
fn children(path: &Path, visited: &mut usize) -> Result<Vec<fs::DirEntry>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(path).map_err(|_| BudgetError::Unavailable)? {
        *visited += 1;
        if *visited > MAX_SCAN {
            return Err(BudgetError::Limit);
        }
        result.push(entry.map_err(|_| BudgetError::Unavailable)?);
    }
    Ok(result)
}
#[cfg(test)]
mod tests;
