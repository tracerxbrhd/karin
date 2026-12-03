// SPDX-License-Identifier: GPL-3.0-or-later
//! The mini player reads and controls the existing Music controller.

use std::{
    rc::{Rc, Weak},
    time::Duration,
};

use gtk::gdk;

use super::{Controller, ReactionSlots};
use crate::{
    artwork::ArtworkPalette,
    playback::{AudioVisualization, PlaybackState},
    queue::RepeatMode,
    settings::{NowPlayingVisualization, NowPlayingWaveSync},
};

#[derive(Clone, Copy)]
pub(in crate::ui) enum MiniCommand {
    Previous,
    PlayPause,
    Next,
    Seek(Duration),
    Volume(f64),
    VolumeSteps(f64),
    Shuffle(bool),
    Repeat,
}

#[derive(Clone, Default)]
pub(in crate::ui) struct MiniSnapshot {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub cover: Option<gdk::Texture>,
    pub position: Option<Duration>,
    pub duration: Option<Duration>,
    pub volume: f64,
    pub playback_state: PlaybackState,
    pub loading: bool,
    pub can_previous: bool,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_seek: bool,
    pub can_volume: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub can_change_order: bool,
    pub visualization: MiniVisualization,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::ui) enum VisualizationPlayback {
    #[default]
    Inactive,
    Paused,
    Playing,
}

impl MiniSnapshot {
    pub(in crate::ui) fn playing(&self) -> bool {
        self.playback_state == PlaybackState::Playing
    }

    pub(in crate::ui) fn visualization_playback(&self) -> VisualizationPlayback {
        if self.volume <= 0.0 {
            return VisualizationPlayback::Inactive;
        }
        match self.playback_state {
            PlaybackState::Playing => VisualizationPlayback::Playing,
            PlaybackState::Paused => VisualizationPlayback::Paused,
            _ => VisualizationPlayback::Inactive,
        }
    }
}

#[derive(Clone, Default)]
pub(in crate::ui) struct MiniVisualization {
    pub mode: NowPlayingVisualization,
    pub wave_sync: NowPlayingWaveSync,
    pub audio: Option<AudioVisualization>,
    pub palette: Option<ArtworkPalette>,
}

#[derive(Clone)]
pub(in crate::ui) struct MiniPlayback(Weak<Controller>);

impl MiniPlayback {
    pub(super) fn new(controller: &Rc<Controller>) -> Self {
        Self(Rc::downgrade(controller))
    }

    #[cfg(test)]
    pub(in crate::ui) fn snapshot(&self) -> Option<MiniSnapshot> {
        self.0.upgrade()?.mini_snapshot()
    }

    pub(in crate::ui) fn snapshot_with_visualization(
        &self,
        can_animate: bool,
    ) -> Option<MiniSnapshot> {
        let controller = self.0.upgrade()?;
        let mut snapshot = controller.mini_snapshot()?;
        if can_animate && snapshot.visualization_playback() != VisualizationPlayback::Inactive {
            let design = controller.persistence.borrow().values.personalization;
            if design.mini_player_visualization
                && design.now_playing_visualization != NowPlayingVisualization::Off
            {
                snapshot.visualization = MiniVisualization {
                    mode: design.now_playing_visualization,
                    wave_sync: design.now_playing_wave_sync,
                    audio: controller.music_audio_visualization(),
                    palette: controller.mini_visualization_palette(),
                };
            }
        }
        Some(snapshot)
    }

    pub(in crate::ui) fn attach_accent(&self, window: &adw::ApplicationWindow) {
        if let Some(controller) = self.0.upgrade() {
            controller.accent.attach_mini(window);
        }
    }

    pub(in crate::ui) fn set_reactions_host(&self, host: Option<&Rc<ReactionSlots>>) {
        if let Some(controller) = self.0.upgrade() {
            controller.set_mini_reactions_host(host);
        }
    }

    pub(in crate::ui) fn command(&self, command: MiniCommand) {
        let Some(controller) = self.0.upgrade() else {
            return;
        };
        let Some(snapshot) = controller.mini_snapshot() else {
            return;
        };
        match command {
            MiniCommand::Previous if snapshot.can_previous => controller.skip_music(false, false),
            MiniCommand::PlayPause if snapshot.can_play_pause => controller.toggle_music(),
            MiniCommand::Next if snapshot.can_next => controller.skip_music(true, false),
            MiniCommand::Seek(position)
                if snapshot.can_seek
                    && snapshot
                        .duration
                        .is_some_and(|duration| position <= duration) =>
            {
                controller.seek_music(position);
            }
            MiniCommand::Volume(volume) if snapshot.can_volume => {
                controller.set_music_volume(volume)
            }
            MiniCommand::VolumeSteps(steps) if snapshot.can_volume => {
                let volume =
                    (snapshot.volume + steps * super::volume_scroll::VOLUME_STEP).clamp(0.0, 1.0);
                if volume != snapshot.volume {
                    controller.set_music_volume(volume);
                }
            }
            MiniCommand::Shuffle(enabled) if snapshot.can_change_order => {
                controller.set_music_shuffle(enabled);
            }
            MiniCommand::Repeat if snapshot.can_change_order => {
                controller.set_music_repeat(snapshot.repeat.next_mode());
            }
            _ => {}
        }
    }
}
