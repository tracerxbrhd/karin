// SPDX-License-Identifier: GPL-3.0-or-later
//! Session desktop controls are an adapter to the existing player and queue.
use super::*;
use crate::{
    artwork::{ArtworkError, ArtworkPalette, ArtworkRequest, CoverPixels, PaletteStamp},
    discord_presence::{Activity, Presence, Progress, Status as DiscordStatus},
    mpris::{Command, LocalArtwork, Metadata, Mpris, Snapshot, Status},
    playback::PlaybackState,
    settings::{AccentMode, Personalization},
};
use gtk::{
    gdk,
    gdk_pixbuf::{Colorspace, Pixbuf},
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant, SystemTime},
};

#[derive(Default)]
pub(super) struct SystemMedia {
    bus: Option<Mpris>,
    discord: Presence,
    discord_event: Option<DiscordEvent>,
    private_listening_watch: Option<(gio::Action, glib::SignalHandlerId)>,
    binding: Option<(u64, crate::queue::OccurrenceId)>,
    serial: u64,
    repeat_restart: Option<u64>,
    snapshot: Snapshot,
    cover_request: Option<(PaletteStamp, ArtworkRequest)>,
    cover_admission: Option<(CoverArt, u8, Instant)>,
    cover_encoding: Option<Receiver<Option<PrivateCover>>>,
    cover: Option<PrivateCover>,
    mini_cover: Option<MiniCover>,
    artwork_appearance: Personalization,
    cover_colors: CoverColors,
    seek: Option<PendingSeek>,
}

#[derive(Clone, Copy)]
struct PendingSeek {
    track_serial: u64,
    source_serial: u64,
    before: u64,
    target: i64,
}

#[derive(Default)]
struct CoverColors {
    decoded: Option<(PaletteStamp, Arc<CoverPixels>)>,
    result: Option<Option<ArtworkPalette>>,
    work: Option<PaletteWork>,
}

struct PaletteWork {
    serial: u64,
    stamp: PaletteStamp,
    result: Receiver<Option<ArtworkPalette>>,
}

impl CoverColors {
    fn retire(&mut self) {
        self.decoded = None;
        self.result = None;
    }

    fn refresh(
        &mut self,
        loader: &ArtworkLoader,
        serial: u64,
        requested: bool,
    ) -> Option<ArtworkPalette> {
        if (self.decoded.is_none() || self.result.is_some() || !requested) && self.work.is_none() {
            return self.result.flatten();
        }
        let stamp = loader.palette_stamp();
        if let Some(pending) = self.work.as_ref() {
            let result = match pending.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Disconnected) => None,
                Err(mpsc::TryRecvError::Empty) => return self.result.flatten(),
            };
            if pending.serial == serial && pending.stamp == stamp && self.decoded.is_some() {
                self.result = Some(result);
            }
            self.work = None;
        }
        if requested
            && self.result.is_none()
            && let Some((source_stamp, pixels)) = &self.decoded
        {
            let source_stamp = *source_stamp;
            let pixels = Arc::clone(pixels);
            let loader = loader.clone();
            let (sender, result) = mpsc::sync_channel(1);
            self.work = Some(PaletteWork {
                serial,
                stamp,
                result,
            });
            // Leave at most one palette computation outstanding. Playback
            // already polls current artwork; it will admit the newest cover
            // when the earlier computation returns.
            glib::spawn_future_local(async move {
                let palette =
                    gio::spawn_blocking(move || loader.cover_palette(&pixels, stamp, source_stamp))
                        .await
                        .ok()
                        .flatten();
                let _ = sender.send(palette);
            });
        }
        self.result.flatten()
    }
}

enum MiniCover {
    Decoded(Arc<CoverPixels>),
    Texture(gdk::Texture),
}

impl MiniCover {
    fn texture(&mut self) -> gdk::Texture {
        match self {
            Self::Decoded(pixels) => {
                let texture = super::super::artwork::texture(Arc::clone(pixels));
                *self = Self::Texture(texture.clone());
                texture
            }
            Self::Texture(texture) => texture.clone(),
        }
    }
}

/// Position ticks keep the existing event while a state, source or seek
/// transition replaces it. Discord itself advances the displayed clock.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DiscordEvent {
    occurrence: u64,
    source: u64,
    source_revision: u64,
    seek: u64,
    paused_since: Option<Instant>,
    position_known: bool,
    duration: Option<Duration>,
}

impl SystemMedia {
    fn retained_mpris_track_id(&self, occurrence: &crate::queue::OccurrenceId) -> Option<u64> {
        self.binding
            .as_ref()
            .filter(|(_, current)| current == occurrence)
            .and(self.snapshot.metadata.as_ref())
            .map(|metadata| metadata.track_id)
    }

    fn publish_discord(
        &mut self,
        track: &Track,
        playback: &crate::playback::PlaybackSnapshot,
        source: u64,
        duration: Option<Duration>,
    ) {
        let progress = if playback.state == PlaybackState::Paused {
            let Some(since) = playback.paused_since else {
                self.clear_discord();
                return;
            };
            Progress::Paused { since }
        } else {
            Progress::Playing {
                position: playback.position,
                duration,
            }
        };
        let event = DiscordEvent {
            occurrence: self.serial,
            source,
            source_revision: playback.source_revision,
            seek: playback.seek_serial,
            paused_since: playback.paused_since,
            position_known: playback.position.is_some(),
            duration,
        };
        if self.discord_event != Some(event) {
            self.discord_event = Some(event);
            self.discord
                .update(Activity::new(track, progress, SystemTime::now()));
        }
    }

    fn clear_discord(&mut self) {
        if self.discord_event.take().is_some() {
            self.discord.update(None);
        }
    }
}

impl Drop for SystemMedia {
    fn drop(&mut self) {
        if let Some((action, handler)) = self.private_listening_watch.take() {
            action.disconnect(handler);
        }
    }
}

/// Only a decoded, public cover is written, never media or a provider address.
/// The app cache path is shared with the host in Flatpak without filesystem
/// grants; both file and directory are removed on replacement/logout/close.
struct PrivateCover {
    file: PathBuf,
    directory: PathBuf,
    artwork: Option<LocalArtwork>,
}
impl PrivateCover {
    fn write(pixels: &CoverPixels) -> Option<Self> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut random = [0; 16];
        SystemRandom::new().fill(&mut random).ok()?;
        let suffix = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let base = glib::user_cache_dir();
        std::fs::create_dir_all(&base).ok()?;
        let directory = base.join(format!("karin-mpris-{suffix}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .ok()?;
        let mut result = Self {
            file: directory.join("cover.png"),
            directory,
            artwork: None,
        };
        let image = Pixbuf::from_mut_slice(
            pixels.bytes.clone(),
            Colorspace::Rgb,
            pixels.alpha,
            8,
            pixels.width,
            pixels.height,
            i32::try_from(pixels.rowstride).ok()?,
        );
        image.savev(&result.file, "png", &[]).ok()?;
        std::fs::set_permissions(&result.file, std::fs::Permissions::from_mode(0o600)).ok()?;
        result.artwork = Some(LocalArtwork::from_file(&result.file)?);
        Some(result)
    }
}
impl Drop for PrivateCover {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_dir(&self.directory);
    }
}

impl Controller {
    pub(super) fn apply_discord_presence_preference(&self, enabled: bool) -> bool {
        let enabled = enabled && !self.private_listening();
        let mut media = self.system_media.borrow_mut();
        let changed = media.discord.enable(enabled);
        if changed {
            media.discord_event = None;
        }
        changed
    }

    fn private_listening(&self) -> bool {
        self.app
            .upgrade()
            .and_then(|app| app.action_state("private-listening"))
            .and_then(|state| state.get::<bool>())
            .unwrap_or(false)
    }

    pub(super) fn discord_status(&self) -> DiscordStatus {
        if self.private_listening() {
            DiscordStatus::PrivateListening
        } else {
            self.system_media.borrow().discord.status()
        }
    }

    #[cfg(test)]
    pub(super) fn use_test_discord_socket(&self, path: PathBuf) {
        self.system_media.borrow_mut().discord.use_test_socket(path);
    }

    #[cfg(test)]
    pub(super) fn discord_enabled_for_test(&self) -> bool {
        self.system_media.borrow().discord.is_enabled()
    }

    pub(super) fn connect_system_media(self: &Rc<Self>) {
        if let Some(app) = self.app.upgrade() {
            // Keep the toggle on the application so closing and recreating a
            // window during a protected worker hold cannot restore publishing.
            let action = app.lookup_action("private-listening").unwrap_or_else(|| {
                let action =
                    gio::SimpleAction::new_stateful("private-listening", None, &false.to_variant());
                app.add_action(&action);
                action.upcast()
            });
            let weak = Rc::downgrade(self);
            let handler = action.connect_state_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.sync_discord_presence_preference();
                }
            });
            self.system_media.borrow_mut().private_listening_watch = Some((action, handler));
        }
        let weak = Rc::downgrade(self);
        let bus = Mpris::new(Rc::new(move |command| {
            if let Some(this) = weak.upgrade() {
                this.system_command(command);
            }
        }));
        self.system_media.borrow_mut().bus = Some(bus);
        self.publish_mpris();
    }

    #[cfg(test)]
    pub(super) fn system_media_available(&self) -> bool {
        self.system_media
            .borrow()
            .bus
            .as_ref()
            .is_some_and(Mpris::is_available)
    }

    #[cfg(test)]
    pub(super) fn note_music_seek(&self, position: Duration) {
        let before = self
            .music_snapshot()
            .map_or(0, |snapshot| snapshot.seek_serial);
        self.note_music_seek_from(position, before);
    }

    pub(super) fn note_music_seek_from(&self, position: Duration, before: u64) {
        if !self.music_matches_occurrence(self.model.borrow().queue.current_occurrence_id()) {
            return;
        }
        let mut media = self.system_media.borrow_mut();
        if self.music_snapshot().is_some_and(|snapshot| {
            snapshot.seekable
                && matches!(
                    snapshot.state,
                    PlaybackState::Ready | PlaybackState::Playing | PlaybackState::Paused
                )
        }) {
            media.seek = Some(PendingSeek {
                track_serial: media.serial,
                source_serial: self.music_serial(),
                before,
                target: micros(position),
            });
        }
    }

    fn system_command(self: &Rc<Self>, command: Command) {
        if self.model.borrow().closed {
            return;
        }
        match command {
            Command::Raise => {
                if let Some(window) = self.window.upgrade() {
                    crate::ui::present_main_window(&window);
                }
            }
            Command::Quit => {
                if let Some(window) = self.window.upgrade() {
                    if let Some(quit) = window.lookup_action("quit") {
                        quit.activate(None);
                    } else {
                        window.close();
                    }
                }
            }
            Command::Play => self.play_music(),
            Command::Pause => self.pause_music(),
            Command::PlayPause => self.toggle_music(),
            Command::Stop if self.is_wave_queue() => self.cancel_wave(),
            Command::Stop => self.stop_music(),
            Command::Next => self.skip_music(true, false),
            Command::Previous => self.skip_music(false, false),
            Command::SetVolume(value) => self.set_music_volume(value.clamp(0.0, 1.0)),
            Command::SetShuffle(enabled) => self.set_music_shuffle(enabled),
            Command::SetRepeat(mode) => self.set_music_repeat(mode),
            Command::SetPosition {
                track_id,
                position_us,
            } => {
                let media = self.system_media.borrow();
                let valid = media.snapshot.can_seek
                    && position_us >= 0
                    && media.snapshot.metadata.as_ref().is_some_and(|metadata| {
                        metadata.track_id == track_id
                            && metadata
                                .length_us
                                .is_none_or(|length| position_us <= length)
                    });
                drop(media);
                if valid {
                    self.seek_music(Duration::from_micros(position_us as u64));
                }
            }
            Command::Seek(offset) => {
                let media = self.system_media.borrow();
                if !media.snapshot.can_seek {
                    return;
                }
                let target = media.snapshot.position_us.saturating_add(offset).max(0);
                let beyond = media
                    .snapshot
                    .metadata
                    .as_ref()
                    .and_then(|m| m.length_us)
                    .is_some_and(|length| target > length);
                drop(media);
                if beyond {
                    self.skip_music(true, false);
                } else {
                    self.seek_music(Duration::from_micros(target as u64));
                }
            }
        }
        self.publish_mpris();
    }

    pub(super) fn note_repeat_restart(&self, serial: u64) {
        self.system_media.borrow_mut().repeat_restart = Some(serial);
    }

    pub(super) fn mini_cover(
        &self,
        generation: u64,
        occurrence: &crate::queue::OccurrenceId,
    ) -> Option<gdk::Texture> {
        let mut media = self.system_media.borrow_mut();
        if !media
            .binding
            .as_ref()
            .is_some_and(|(current_generation, current)| {
                generation == *current_generation && occurrence == current
            })
        {
            return None;
        }
        media.mini_cover.as_mut().map(MiniCover::texture)
    }

    pub(super) fn mini_visualization_palette(&self) -> Option<ArtworkPalette> {
        let model = self.model.borrow();
        let occurrence = model.queue.current_occurrence_id()?;
        let loader = self.artwork.as_ref()?;
        let mut media = self.system_media.borrow_mut();
        let (generation, current) = media.binding.as_ref()?;
        if *generation != model.generation || current != occurrence {
            return None;
        }
        let serial = media.serial;
        media.cover_colors.refresh(loader, serial, true)
    }

    pub(super) fn sync_artwork_appearance(&self, preferences: Personalization) {
        self.system_media.borrow_mut().artwork_appearance = preferences;
        self.refresh_artwork_appearance();
    }

    pub(super) fn refresh_artwork_appearance(&self) {
        let (preferences, palette) = {
            let mut media = self.system_media.borrow_mut();
            let preferences = media.artwork_appearance;
            let requested = preferences.accent_mode == AccentMode::Adaptive
                || self.now_playing.needs_artwork_palette();
            let serial = media.serial;
            let palette = self
                .artwork
                .as_ref()
                .and_then(|loader| media.cover_colors.refresh(loader, serial, requested));
            (preferences, palette)
        };
        self.accent
            .apply(preferences.accent_mode, preferences.custom_accent, palette);
        self.set_now_playing_palette(palette);
    }

    #[cfg(test)]
    pub(super) fn current_artwork_palette(&self) -> Option<ArtworkPalette> {
        self.system_media.borrow().cover_colors.result.flatten()
    }

    pub(super) fn clear_artwork_palette_cache(&self) {
        if let Some(loader) = &self.artwork {
            loader.clear_cover_palettes();
        }
    }

    pub(super) fn clear_system_media(&self) {
        let mut media = self.system_media.borrow_mut();
        media.discord_event = None;
        media.discord.retire_activity();
        media.binding = None;
        media.repeat_restart = None;
        media.cover_request = None;
        media.cover_admission = None;
        media.cover_encoding = None;
        media.cover = None;
        media.mini_cover = None;
        media.cover_colors.retire();
        media.seek = None;
        media.snapshot = Snapshot::default();
        if let Some(bus) = &media.bus {
            bus.publish(media.snapshot.clone());
        }
        drop(media);
        self.refresh_artwork_appearance();
    }
    pub(super) fn shutdown_system_media(&self) {
        let worker = self.system_media.borrow_mut().discord.shutdown();
        self.clear_system_media();
        let mut media = self.system_media.borrow_mut();
        if let Some(bus) = media.bus.take() {
            bus.shutdown();
        }
        if let Some(worker) = worker {
            let hold = self.app.upgrade().map(|app| app.hold());
            glib::spawn_future_local(async move {
                let _hold = hold;
                let _ = gio::spawn_blocking(move || worker.join()).await;
            });
        }
    }

    pub(super) fn publish_mpris(&self) {
        let model = self.model.borrow();
        let ready = model.account_valid && !model.closed && player::token_allows_playback(&model);
        let selected = if ready { model.queue.current() } else { None };
        let occurrence = selected.and_then(|_| model.queue.current_occurrence_id());
        let key = occurrence
            .cloned()
            .map(|occurrence| (model.generation, occurrence));
        // Selection changes before the previous worker is retired. Scope its
        // playback facts to the occurrence, even for equal provider track IDs.
        let source_current = self.music_matches_occurrence(occurrence);
        let source_serial = self.music_serial();
        let snapshot = source_current.then(|| self.music_snapshot()).flatten();
        let state = snapshot.as_ref().map_or(PlaybackState::Idle, |s| s.state);
        let requested = source_current && self.music_requested();
        let renewing = source_current && self.source_renewal_active();
        let mut media = self.system_media.borrow_mut();
        // A network transition can retire generation-bound work while the
        // same queue occurrence remains selected and keeps its MPRIS path.
        let track_id = occurrence.and_then(|id| media.retained_mpris_track_id(id));
        let binding_changed = media.binding != key;
        if binding_changed {
            media.binding = key;
            media.repeat_restart = None;
            media.serial = media.serial.wrapping_add(1).max(1);
            media.cover_request = None;
            media.cover_encoding = None;
            media.cover = None;
            media.mini_cover = None;
            media.cover_colors.retire();
            media.seek = None;
            media.cover_admission = selected
                .and_then(|track| track.cover.clone())
                .map(|cover| (cover, 0, Instant::now()));
        }
        // Busy is only local admission failure; retry it at most three times.
        // A network rejection/failure is never retried automatically.
        if let Some((cover, attempt, due)) = media.cover_admission.clone()
            && Instant::now() >= due
        {
            media.cover_admission = None;
            if let Some(loader) = &self.artwork {
                let stamp = loader.palette_stamp();
                match loader.request(&cover, 256, loader.epoch()) {
                    Ok(request) => media.cover_request = Some((stamp, request)),
                    Err(ArtworkError::Busy) if attempt < 2 => {
                        media.cover_admission = Some((
                            cover,
                            attempt + 1,
                            Instant::now() + Duration::from_millis(100),
                        ))
                    }
                    Err(_) => {}
                }
            }
        }
        let mut artwork_changed = binding_changed;
        if let Some((stamp, result)) = media
            .cover_request
            .as_ref()
            .and_then(|(stamp, request)| request.try_result().map(|result| (*stamp, result)))
        {
            media.cover_request = None;
            if let Ok(pixels) = result {
                // Mini reuses the already-decoded current cover. Convert it
                // into a GTK texture only when that view asks for the image.
                media.mini_cover = Some(MiniCover::Decoded(Arc::clone(&pixels)));
                media.cover_colors.decoded = Some((stamp, Arc::clone(&pixels)));
                artwork_changed = true;
                let (tx, rx) = mpsc::sync_channel(1);
                media.cover_encoding = Some(rx);
                let app = self.app.upgrade();
                glib::spawn_future_local(async move {
                    let _hold = app.as_ref().map(|app| app.hold());
                    let result = gio::spawn_blocking(move || PrivateCover::write(&pixels))
                        .await
                        .ok()
                        .flatten();
                    let _ = tx.send(result);
                });
            }
        }
        if let Some(result) = media
            .cover_encoding
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            media.cover_encoding = None;
            media.cover = result;
        }
        let duration = snapshot
            .as_ref()
            .and_then(|s| s.duration)
            .map(micros)
            .or_else(|| {
                selected
                    .and_then(|track| track.duration_ms)
                    .map(|ms| i64::try_from(ms.saturating_mul(1000)).unwrap_or(i64::MAX))
            });
        let has_source = snapshot.as_ref().is_some_and(|s| s.worker_running);
        if media.discord.is_enabled()
            && has_source
            && !requested
            && !renewing
            && matches!(state, PlaybackState::Playing | PlaybackState::Paused)
            && let (Some(track), Some(playback)) = (selected, snapshot.as_ref())
        {
            let duration =
                duration.and_then(|micros| u64::try_from(micros).ok().map(Duration::from_micros));
            media.publish_discord(track, playback, source_serial, duration);
        } else {
            media.clear_discord();
        }
        let status = match state {
            PlaybackState::Playing => Status::Playing,
            PlaybackState::Paused | PlaybackState::Ready => Status::Paused,
            _ => Status::Stopped,
        };
        let can_seek = ready
            && has_source
            && snapshot.as_ref().is_some_and(|s| s.seekable)
            && matches!(
                state,
                PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Ready
            );
        let radio_navigation = self.wave_current_allowed();
        let resumable_audio = has_source
            && matches!(
                state,
                PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Ready
            );
        let next = radio_navigation && (model.queue.can_go_next() || self.is_wave_queue());
        let previous = radio_navigation && model.queue.can_go_previous();
        let published = Snapshot {
            status,
            metadata: selected.map(|track| Metadata {
                track_id: track_id.unwrap_or(media.serial),
                title: track.title.clone(),
                artists: track.artists.clone(),
                album: track.album_title.clone(),
                length_us: duration,
                artwork: media.cover.as_ref().and_then(|cover| cover.artwork.clone()),
            }),
            position_us: snapshot
                .as_ref()
                .and_then(|s| s.position)
                .or_else(|| selected.and_then(|_| self.continuation_position()))
                .map_or(0, micros),
            volume: snapshot
                .as_ref()
                .map_or_else(|| self.music_volume(), |snapshot| snapshot.volume),
            can_play: ready
                && selected.is_some_and(|track| track.available)
                && !requested
                && state != PlaybackState::Loading
                && (radio_navigation || resumable_audio),
            // PlayPause is gated by CanPause in MPRIS, including a selected
            // stopped track that the same media key can explicitly restart.
            can_pause: ready
                && selected.is_some_and(|track| track.available)
                && (!requested || renewing)
                && state != PlaybackState::Loading
                && (radio_navigation || resumable_audio),
            can_seek,
            can_go_next: ready && selected.is_some() && next,
            can_go_previous: ready && selected.is_some() && previous,
            can_control: !model.closed,
            repeat_mode: model.queue.repeat_mode(),
            shuffle: model.queue.shuffle(),
        };
        // A stopped/replaced/loading pipeline cannot acknowledge a seek from
        // the previous worker, even when the same queue item remains selected.
        if !can_seek && !renewing {
            media.seek = None;
        }
        // A same-occurrence replay keeps its opaque track path. Acknowledge
        // the new worker's real position once; an unrelated Stop/replacement
        // invalidates the serial and cannot resurrect a discarded seek.
        let mut acknowledged_seek = None;
        if let Some(expected) = media.repeat_restart {
            if expected != source_serial || !source_current || state == PlaybackState::Error {
                media.repeat_restart = None;
            } else if can_seek {
                acknowledged_seek = snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.position)
                    .map(micros);
                if acknowledged_seek.is_some() {
                    media.repeat_restart = None;
                }
            }
        }
        if let Some(seek) = media.seek {
            if seek.track_serial != media.serial || seek.source_serial != source_serial {
                media.seek = None;
            } else if can_seek
                && snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.seek_serial != seek.before
                        && snapshot.seek_position.map(micros) == Some(seek.target)
                })
            {
                acknowledged_seek = Some(seek.target);
                media.seek = None;
            }
        }
        media.snapshot = published.clone();
        if let Some(bus) = &media.bus {
            bus.publish(published);
            if let Some(position) = acknowledged_seek {
                bus.seeked(position);
            }
        }
        let refresh_appearance = artwork_changed || media.cover_colors.work.is_some();
        drop(media);
        drop(model);
        if refresh_appearance {
            self.refresh_artwork_appearance();
        }
    }
}
fn micros(value: Duration) -> i64 {
    i64::try_from(value.as_micros()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpris_path_survives_generation_change_for_only_the_same_occurrence() {
        let mut queue = MusicQueue::new();
        let track = Track {
            id: "42".into(),
            title: "Synthetic track".into(),
            artists: Vec::new(),
            artist_links: Vec::new(),
            album_id: None,
            album_title: None,
            duration_ms: None,
            cover: None,
            explicit: false,
            available: true,
        };
        queue.append(track.clone()).unwrap();
        queue.append(track).unwrap();
        let occurrence = queue.current_occurrence_id().unwrap().clone();
        let mut media = SystemMedia::default();
        media.snapshot.metadata = Some(Metadata {
            track_id: 2,
            title: "Synthetic track".into(),
            artists: Vec::new(),
            album: None,
            length_us: None,
            artwork: None,
        });
        media.binding = Some((7, occurrence.clone()));
        media.serial = 3;
        let new_binding = Some((8, occurrence.clone()));
        assert_ne!(media.binding, new_binding);
        assert_eq!(media.retained_mpris_track_id(&occurrence), Some(2));
        media.binding = new_binding;
        assert_eq!(media.retained_mpris_track_id(&occurrence), Some(2));
        queue.select(1).unwrap();
        assert_eq!(
            media.retained_mpris_track_id(queue.current_occurrence_id().unwrap()),
            None
        );
        media.binding = None;
        assert_eq!(media.retained_mpris_track_id(&occurrence), None);
    }

    #[test]
    fn completed_palette_needs_the_current_track_and_cache_stamp() {
        let loader = ArtworkLoader::new().unwrap();
        let stamp = loader.palette_stamp();
        let image = Arc::new(CoverPixels {
            width: 1,
            height: 1,
            rowstride: 3,
            alpha: false,
            bytes: vec![17, 56, 179],
            palette_cacheable: false,
        });
        let palette = loader.cover_palette(&image, stamp, stamp).unwrap();
        let finished = |serial| {
            let (sender, result) = mpsc::sync_channel(1);
            sender.send(Some(palette)).unwrap();
            PaletteWork {
                serial,
                stamp,
                result,
            }
        };
        let mut colors = CoverColors {
            decoded: Some((stamp, image)),
            result: None,
            work: Some(finished(7)),
        };
        assert_eq!(colors.refresh(&loader, 8, false), None);
        colors.work = Some(finished(8));
        assert_eq!(colors.refresh(&loader, 8, false), Some(palette));
        colors.result = None;
        colors.work = Some(finished(8));
        loader.clear_cover_palettes();
        assert_eq!(colors.refresh(&loader, 8, false), None);
        colors.work = Some(finished(9));
        colors.retire();
        assert_eq!(colors.refresh(&loader, 9, false), None);
    }

    #[test]
    fn desktop_cover_is_a_private_png_and_is_removed_on_discard() {
        use std::os::unix::fs::PermissionsExt;
        let pixels = CoverPixels {
            width: 2,
            height: 2,
            rowstride: 8,
            alpha: true,
            palette_cacheable: false,
            bytes: vec![
                20, 40, 80, 255, 20, 40, 80, 255, 20, 40, 80, 255, 20, 40, 80, 255,
            ],
        };
        let cover = PrivateCover::write(&pixels).expect("bounded synthetic PNG export");
        let file = cover.file.clone();
        let directory = cover.directory.clone();
        assert!(cover.artwork.is_some());
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(LocalArtwork::from_file(&file).is_some());
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(receiver);
        assert!(sender.send(cover).is_err());
        assert!(!file.exists());
        assert!(!directory.exists());
    }
}
