// SPDX-License-Identifier: GPL-3.0-or-later
//! A paint-only backdrop for the expanded player.

use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk, subclass::prelude::*};

use crate::{
    artwork::ArtworkPalette,
    playback::{AudioVisualization, AudioVisualizationSample},
    settings::{AccentColor, NowPlayingBackground, NowPlayingMotion},
};

const TRANSITION_MS: u32 = 420;
const MOTION_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct AudioMotion {
    bass: f32,
    air: f32,
    energy: f32,
}

impl AudioMotion {
    fn follow(self, sample: Option<AudioVisualizationSample>) -> Self {
        let target = sample.map_or(Self::default(), |sample| Self {
            bass: sample.bass,
            air: sample.mid * 0.4 + sample.treble * 0.6,
            energy: sample.energy,
        });
        Self {
            bass: follow_energy(self.bass, target.bass),
            air: follow_energy(self.air, target.air),
            energy: follow_energy(self.energy, target.energy),
        }
    }
}

fn follow_energy(current: f32, target: f32) -> f32 {
    let delta = target - current;
    if delta.abs() < 0.008 {
        target
    } else {
        // A faster attack follows accents. The gentler release avoids flicker.
        current + delta * if delta > 0.0 { 0.64 } else { 0.26 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tint {
    color: [f32; 3],
    opacity: f32,
}

impl Tint {
    fn new(color: AccentColor, opacity: f32, dark: bool) -> Self {
        // A single affine transform per theme preserves hue. The opacity of
        // each gradient keeps these colors away from the text contrast limit.
        let (base, strength) = if dark { (0.07, 0.63) } else { (0.67, 0.33) };
        let color = color
            .channels()
            .map(|channel| base + f32::from(channel) / 255.0 * strength);
        Self { color, opacity }
    }

    fn between(self, next: Self, t: f32) -> Self {
        let previous = self.opacity * (1.0 - t);
        let following = next.opacity * t;
        let opacity = previous + following;
        let color = if opacity > 0.0 {
            std::array::from_fn(|i| {
                (self.color[i] * previous + next.color[i] * following) / opacity
            })
        } else {
            [0.0; 3]
        };
        Self { color, opacity }
    }

    fn stop(self, offset: f32, amount: f32) -> gsk::ColorStop {
        let [r, g, b] = self.color;
        gsk::ColorStop::new(offset, gdk::RGBA::new(r, g, b, self.opacity * amount))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Paint {
    wash: Tint,
    cover: Tint,
    opposite: Tint,
    lower: Tint,
}

impl Paint {
    fn from_colors(mode: NowPlayingBackground, colors: [AccentColor; 3], dark: bool) -> Self {
        let tint = |color, opacity| Tint::new(color, opacity, dark);
        let [primary, secondary, tertiary] = colors;
        match mode {
            NowPlayingBackground::System => Self::default(),
            NowPlayingBackground::Gradient => Self {
                wash: tint(primary, 0.44),
                ..Self::default()
            },
            NowPlayingBackground::Glow => Self {
                cover: tint(primary, 0.46),
                ..Self::default()
            },
            NowPlayingBackground::Atmosphere => Self {
                wash: tint(primary, 0.23),
                cover: tint(primary, 0.35),
                opposite: tint(secondary, 0.32),
                lower: tint(tertiary, 0.19),
            },
        }
    }

    fn between(self, next: Self, t: f32) -> Self {
        Self {
            wash: self.wash.between(next.wash, t),
            cover: self.cover.between(next.cover, t),
            opposite: self.opposite.between(next.opposite, t),
            lower: self.lower.between(next.lower, t),
        }
    }
}

struct AppearanceSignals {
    manager: adw::StyleManager,
    dark: glib::SignalHandlerId,
    contrast: glib::SignalHandlerId,
    settings: gtk::Settings,
    motion: glib::SignalHandlerId,
}

impl AppearanceSignals {
    fn disconnect(self) {
        self.manager.disconnect(self.dark);
        self.manager.disconnect(self.contrast);
        self.settings.disconnect(self.motion);
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Backdrop {
        pub(super) mode: Cell<NowPlayingBackground>,
        pub(super) motion: Cell<NowPlayingMotion>,
        pub(super) palette: Cell<Option<ArtworkPalette>>,
        pub(super) artwork: glib::WeakRef<gtk::Widget>,
        pub(super) paint: Cell<Paint>,
        pub(super) target: Cell<Paint>,
        pub(super) animation: RefCell<Option<adw::TimedAnimation>>,
        pub(super) signals: RefCell<Option<AppearanceSignals>>,
        pub(super) toplevel: RefCell<Option<(gdk::Toplevel, glib::SignalHandlerId)>>,
        pub(super) playing: Cell<bool>,
        pub(super) audio: RefCell<Option<AudioVisualization>>,
        pub(super) audio_timer: RefCell<Option<glib::SourceId>>,
        pub(super) audio_motion: Cell<AudioMotion>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Backdrop {
        const NAME: &'static str = "KarinNowPlayingBackdrop";
        type Type = super::Backdrop;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Backdrop {
        fn dispose(&self) {
            self.obj().stop_transition();
            self.obj().unwatch_window();
            if let Some(signals) = self.signals.take() {
                signals.disconnect();
            }
        }
    }

    impl WidgetImpl for Backdrop {
        fn root(&self) {
            self.parent_root();
            self.obj().watch_appearance();
        }

        fn unroot(&self) {
            self.obj().stop_transition();
            self.obj().unwatch_window();
            if let Some(signals) = self.signals.take() {
                signals.disconnect();
            }
            self.parent_unroot();
        }

        fn map(&self) {
            self.parent_map();
            self.obj().watch_window();
            self.obj().refresh(false);
        }

        fn unmap(&self) {
            self.obj().stop_transition();
            self.obj().unwatch_window();
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let paint = self.paint.get();
            if paint != Paint::default() {
                let obj = self.obj();
                let width = obj.width() as f32;
                let height = obj.height() as f32;
                if width > 0.0 && height > 0.0 {
                    let artwork = self.artwork.upgrade().filter(|artwork| artwork.is_mapped());
                    let cover = artwork
                        .and_then(|artwork| artwork.compute_bounds(&*obj))
                        .map_or([width * 0.44, height * 0.43], |bounds| {
                            [
                                (bounds.x() + bounds.width() * 0.5).clamp(0.0, width),
                                (bounds.y() + bounds.height() * 0.5).clamp(0.0, height),
                            ]
                        });
                    snapshot_backdrop(
                        snapshot,
                        paint,
                        width,
                        height,
                        cover,
                        self.audio_motion.get(),
                    );
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Backdrop(ObjectSubclass<imp::Backdrop>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Backdrop {
    pub(super) fn new() -> Self {
        let backdrop: Self = glib::Object::new();
        backdrop.set_widget_name("music-now-playing-backdrop");
        backdrop.set_can_target(false);
        backdrop.set_accessible_role(gtk::AccessibleRole::Presentation);
        backdrop
    }

    pub(super) fn set_artwork(&self, artwork: &impl IsA<gtk::Widget>) {
        self.imp().artwork.set(Some(artwork.as_ref()));
    }

    pub(super) fn set_mode(&self, mode: NowPlayingBackground, motion: NowPlayingMotion) {
        let state = self.imp();
        let changed_mode = state.mode.replace(mode) != mode;
        let changed_motion = state.motion.replace(motion) != motion;
        if changed_mode || changed_motion {
            self.refresh(!changed_motion);
        }
    }

    pub(super) fn set_palette(&self, palette: Option<ArtworkPalette>) {
        if self.imp().palette.replace(palette) != palette {
            self.refresh(true);
        }
    }

    pub(super) fn sync_audio(&self, source: Option<AudioVisualization>, playing: bool) {
        let state = self.imp();
        if state.audio.borrow().as_ref() != source.as_ref() {
            self.stop_audio_motion();
            state.audio.replace(source);
            self.set_audio_motion(AudioMotion::default());
        }
        state.playing.set(playing);
        self.sync_audio_motion();
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn audio_motion_is_neutral(&self) -> bool {
        self.imp().audio_motion.get() == AudioMotion::default()
    }

    pub(super) fn position_changed(&self) {
        if self.is_mapped() && self.imp().paint.get() != Paint::default() {
            self.queue_draw();
        }
    }

    pub(super) fn needs_palette(&self) -> bool {
        self.is_mapped()
            && self.imp().mode.get() != NowPlayingBackground::System
            && !self.style_manager().is_high_contrast()
    }

    fn style_manager(&self) -> adw::StyleManager {
        adw::StyleManager::for_display(&self.display())
    }

    fn watch_appearance(&self) {
        let manager = self.style_manager();
        let settings = self.settings();
        let dark = manager.connect_dark_notify({
            let weak = self.downgrade();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.refresh(false);
                }
            }
        });
        let contrast = manager.connect_high_contrast_notify({
            let weak = self.downgrade();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.refresh(false);
                }
            }
        });
        let motion = settings.connect_gtk_enable_animations_notify({
            let weak = self.downgrade();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.refresh(false);
                }
            }
        });
        self.imp().signals.replace(Some(AppearanceSignals {
            manager,
            dark,
            contrast,
            settings,
            motion,
        }));
    }

    fn watch_window(&self) {
        let Some(window) = self
            .native()
            .and_then(|native| native.surface())
            .and_downcast::<gdk::Toplevel>()
        else {
            return;
        };
        let was_minimized = Cell::new(window.state().contains(gdk::ToplevelState::MINIMIZED));
        let weak = self.downgrade();
        let handler = window.connect_state_notify(move |window| {
            let minimized = window.state().contains(gdk::ToplevelState::MINIMIZED);
            if was_minimized.replace(minimized) != minimized
                && let Some(view) = weak.upgrade()
            {
                view.refresh(false);
            }
        });
        self.imp().toplevel.replace(Some((window, handler)));
    }

    fn unwatch_window(&self) {
        self.stop_audio_motion();
        if let Some((window, handler)) = self.imp().toplevel.take() {
            window.disconnect(handler);
        }
    }

    fn can_animate(&self) -> bool {
        self.imp().motion.get() == NowPlayingMotion::AudioReactive
            && self.is_mapped()
            && self.settings().is_gtk_enable_animations()
            && !self.style_manager().is_high_contrast()
            && !self
                .imp()
                .toplevel
                .borrow()
                .as_ref()
                .is_some_and(|(window, _)| window.state().contains(gdk::ToplevelState::MINIMIZED))
    }

    fn sync_audio_motion(&self) {
        let state = self.imp();
        if !state.playing.get()
            || state.mode.get() == NowPlayingBackground::System
            || state.paint.get() == Paint::default()
            || !self.can_animate()
        {
            self.stop_audio_motion();
            return;
        }
        if state.audio_timer.borrow().is_some() {
            return;
        }
        let Some(audio) = state.audio.borrow().clone() else {
            return;
        };
        audio.set_enabled(true);
        let weak = self.downgrade();
        let timer = glib::timeout_add_local(MOTION_INTERVAL, move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            view.set_audio_motion(view.imp().audio_motion.get().follow(audio.sample()));
            glib::ControlFlow::Continue
        });
        state.audio_timer.replace(Some(timer));
    }

    fn stop_audio_motion(&self) {
        let state = self.imp();
        if let Some(source) = state.audio_timer.take() {
            source.remove();
            if let Some(audio) = state.audio.borrow().as_ref() {
                audio.set_enabled(false);
            }
        }
    }

    fn set_audio_motion(&self, motion: AudioMotion) {
        if self.imp().audio_motion.replace(motion) != motion && self.is_mapped() {
            self.queue_draw();
        }
    }

    fn stop_transition(&self) {
        if let Some(animation) = self.imp().animation.take() {
            animation.pause();
        }
    }

    fn refresh(&self, animate: bool) {
        let state = self.imp();
        let manager = self.style_manager();
        let contrast = manager.is_high_contrast();
        let next = state
            .palette
            .get()
            .filter(|_| !contrast)
            .map_or_else(Paint::default, |palette| {
                Paint::from_colors(state.mode.get(), palette.colors(), manager.is_dark())
            });

        // The next map draws retained colors directly. No frame source is
        // installed for an unmapped background, even if the track changes.
        let permitted = self.can_animate();
        if !permitted || next == Paint::default() {
            self.set_audio_motion(AudioMotion::default());
        }
        if !animate || !permitted {
            state.target.set(next);
            self.stop_transition();
            self.set_paint(next);
            self.sync_audio_motion();
            return;
        }
        self.sync_audio_motion();
        if state.target.replace(next) == next {
            return;
        }
        self.stop_transition();
        let previous = state.paint.get();
        if previous == next {
            return;
        }
        let weak = self.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |progress| {
            if let Some(view) = weak.upgrade() {
                view.set_paint(previous.between(next, progress as f32));
            }
        });
        let animation = adw::TimedAnimation::new(self, 0.0, 1.0, TRANSITION_MS, target);
        animation.set_easing(adw::Easing::EaseInOutCubic);
        let weak = self.downgrade();
        animation.connect_done(move |_| {
            if let Some(view) = weak.upgrade() {
                view.imp().animation.take();
                view.set_paint(next);
            }
        });
        state.animation.replace(Some(animation.clone()));
        animation.play();
    }

    fn set_paint(&self, paint: Paint) {
        let previous = self.imp().paint.replace(paint);
        if previous == paint {
            return;
        }
        let has_artwork_colors = paint != Paint::default();
        if has_artwork_colors != (previous != Paint::default()) {
            if let Some(layers) = self.parent() {
                let class = "music-now-playing-artwork-background";
                if has_artwork_colors {
                    layers.add_css_class(class);
                } else {
                    layers.remove_css_class(class);
                }
            }
            self.sync_audio_motion();
        }
        if self.is_mapped() {
            self.queue_draw();
        }
    }
}

fn snapshot_backdrop(
    snapshot: &gtk::Snapshot,
    paint: Paint,
    width: f32,
    height: f32,
    cover: [f32; 2],
    motion: AudioMotion,
) {
    let x = width * (motion.bass * 0.17 - motion.air * 0.09);
    let y = height * (motion.air * 0.10 - motion.energy * 0.09);
    let zoom = 1.0 + motion.energy * 0.12;
    let bounds = graphene::Rect::new(0.0, 0.0, width, height);
    if paint.wash.opacity > 0.0 {
        snapshot.append_linear_gradient(
            &bounds,
            &graphene::Point::new(width * 0.27 + x, y),
            &graphene::Point::new(width * 0.63 - x * 0.5, height * 0.96 + y),
            &[
                paint.wash.stop(0.0, 1.0),
                paint.wash.stop(0.54, 0.43),
                paint.wash.stop(1.0, 0.0),
            ],
        );
    }
    for (tint, center, radii) in [
        (paint.cover, [cover[0] + x, cover[1] + y], [0.46, 0.57]),
        (
            paint.opposite,
            [width * 0.91 - x, height * 0.27 - y],
            [0.63, 0.65],
        ),
        (
            paint.lower,
            [width * 0.61 + x * 0.6, height * 0.96 - y],
            [0.62, 0.50],
        ),
    ] {
        if tint.opacity > 0.0 {
            snapshot.append_radial_gradient(
                &bounds,
                &graphene::Point::new(center[0], center[1]),
                width * radii[0] * zoom,
                height * radii[1] * zoom,
                0.0,
                1.0,
                &[
                    tint.stop(0.0, 1.0),
                    tint.stop(0.50, 0.32),
                    tint.stop(1.0, 0.0),
                ],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: [AccentColor; 3] = [
        AccentColor::new(231, 90, 51),
        AccentColor::new(21, 96, 210),
        AccentColor::new(251, 171, 29),
    ];

    #[test]
    fn music_motion_responds_to_bands_and_settles_without_audio() {
        let neutral = AudioMotion::default();
        let bass = neutral.follow(Some(AudioVisualizationSample {
            bass: 1.0,
            mid: 0.0,
            treble: 0.0,
            energy: 0.5,
        }));
        let treble = neutral.follow(Some(AudioVisualizationSample {
            bass: 0.0,
            mid: 0.0,
            treble: 1.0,
            energy: 0.5,
        }));
        assert!(bass.bass > 0.6 && bass.air == 0.0);
        assert!(treble.air > 0.3 && treble.bass == 0.0);
        assert_eq!(bass.energy, treble.energy);
        assert!(bass.follow(None).bass < bass.bass);
        assert_eq!((0..32).fold(bass, |motion, _| motion.follow(None)), neutral);
    }

    #[test]
    fn now_playing_background_modes_have_distinct_bounded_layers() {
        use NowPlayingBackground::{Atmosphere, Glow, Gradient, System};
        assert_eq!(Paint::from_colors(System, COLORS, true), Paint::default());
        let gradient = Paint::from_colors(Gradient, COLORS, true);
        let glow = Paint::from_colors(Glow, COLORS, true);
        assert_eq!(gradient.cover, Tint::default());
        assert_eq!(glow.wash, Tint::default());
        let atmosphere = Paint::from_colors(Atmosphere, COLORS, true);
        assert_ne!(atmosphere.cover.color, atmosphere.opposite.color);
        assert_ne!(atmosphere.opposite.color, atmosphere.lower.color);
        for tint in [
            atmosphere.wash,
            atmosphere.cover,
            atmosphere.opposite,
            atmosphere.lower,
        ] {
            assert!(tint.color.into_iter().all(|channel| channel <= 0.70));
        }
        let light = Paint::from_colors(Atmosphere, COLORS, false);
        assert!(light.cover.color.into_iter().all(|channel| channel >= 0.67));
    }

    #[test]
    fn interrupted_tint_transitions_do_not_introduce_a_flash() {
        let red = Tint::new(COLORS[0], 0.42, true);
        let blue = Tint::new(COLORS[1], 0.42, true);
        let faded = Tint::default().between(red, 0.5);
        assert_eq!(faded.opacity, red.opacity * 0.5);
        for (faded, red) in faded.color.into_iter().zip(red.color) {
            assert!((faded - red).abs() < f32::EPSILON);
        }
        let restarted = faded.between(blue, 0.0);
        for (previous, repeated) in faded.color.into_iter().zip(restarted.color) {
            assert!((previous - repeated).abs() < f32::EPSILON);
        }
        assert_eq!(restarted.opacity, faded.opacity);
    }
}
