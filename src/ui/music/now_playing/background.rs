// SPDX-License-Identifier: GPL-3.0-or-later
//! A paint-only backdrop for the expanded player.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk, subclass::prelude::*};

use crate::{
    artwork::ArtworkPalette,
    playback::{AudioVisualization, AudioVisualizationSubscription},
    settings::{AccentColor, NowPlayingBackground, NowPlayingVisualization},
};

use super::super::mini::VisualizationPlayback;

mod gradient;
mod mini_visualization;
mod motion;
mod panel_blur;
mod visualization;

use gradient::Field;
use motion::{Animator, Motion};
use panel_blur::PanelBlur;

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

struct AudioMotionSources {
    frame: gtk::TickCallbackId,
    fallback: glib::SourceId,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Backdrop {
        pub(super) compact: Cell<bool>,
        pub(super) mode: Cell<NowPlayingBackground>,
        pub(super) visualization: Cell<NowPlayingVisualization>,
        pub(super) palette: Cell<Option<ArtworkPalette>>,
        pub(super) artwork: glib::WeakRef<gtk::Widget>,
        pub(super) player: glib::WeakRef<gtk::Widget>,
        pub(super) metadata: glib::WeakRef<gtk::Widget>,
        pub(super) panel: glib::WeakRef<gtk::Widget>,
        pub(super) panel_viewport: glib::WeakRef<gtk::Widget>,
        pub(super) panel_blur: PanelBlur,
        pub(super) paint: Cell<Paint>,
        pub(super) field: RefCell<Option<(Field, gsk::RenderNode)>>,
        pub(super) desired_field: Cell<Option<Field>>,
        pub(super) preparing_field: Cell<bool>,
        pub(super) signals: RefCell<Option<AppearanceSignals>>,
        pub(super) toplevel: RefCell<Option<(gdk::Toplevel, glib::SignalHandlerId)>>,
        pub(super) playback: Cell<VisualizationPlayback>,
        pub(super) audio: RefCell<Option<AudioVisualization>>,
        pub(super) subscription: RefCell<Option<AudioVisualizationSubscription>>,
        pub(super) audio_updates: RefCell<Option<AudioMotionSources>>,
        pub(super) audio_motion: Cell<Motion>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Backdrop {
        const NAME: &'static str = "KarinNowPlayingBackdrop";
        type Type = super::Backdrop;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Backdrop {
        fn dispose(&self) {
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
            self.obj().unwatch_window();
            if let Some(signals) = self.signals.take() {
                signals.disconnect();
            }
            self.parent_unroot();
        }

        fn map(&self) {
            self.parent_map();
            self.obj().watch_window();
            self.obj().refresh();
        }

        fn unmap(&self) {
            self.obj().unwatch_window();
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().snapshot_layers(snapshot);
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

    pub(in crate::ui) fn new_compact() -> Self {
        let backdrop = Self::new();
        backdrop.imp().compact.set(true);
        backdrop.set_widget_name("karin-mini-backdrop");
        backdrop
    }

    pub(in crate::ui) fn set_artwork(&self, artwork: &impl IsA<gtk::Widget>) {
        self.imp().artwork.set(Some(artwork.as_ref()));
    }

    pub(super) fn set_player(
        &self,
        player: &gtk::ScrolledWindow,
        metadata: &impl IsA<gtk::Widget>,
    ) {
        let state = self.imp();
        state.player.set(Some(player.upcast_ref()));
        state.metadata.set(Some(metadata.as_ref()));
        let weak = self.downgrade();
        player.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                view.position_changed();
                view.sync_audio_motion();
            }
        });
        let weak = self.downgrade();
        player.connect_unmap(move |_| {
            if let Some(view) = weak.upgrade() {
                view.stop_audio_motion();
                view.position_changed();
            }
        });
        let weak = self.downgrade();
        player.vadjustment().connect_value_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.position_changed();
            }
        });
    }

    pub(super) fn set_panel(
        &self,
        panel: &impl IsA<gtk::Widget>,
        viewport: &impl IsA<gtk::Widget>,
    ) {
        let state = self.imp();
        state.panel.set(Some(panel.as_ref()));
        state.panel_viewport.set(Some(viewport.as_ref()));
    }

    pub(in crate::ui) fn set_mode(
        &self,
        mode: NowPlayingBackground,
        visualization: NowPlayingVisualization,
    ) {
        let state = self.imp();
        let changed_mode = state.mode.replace(mode) != mode;
        let changed_visualization = state.visualization.replace(visualization) != visualization;
        if changed_mode || changed_visualization {
            self.refresh();
        }
    }

    pub(in crate::ui) fn set_palette(&self, palette: Option<ArtworkPalette>) {
        if self.imp().palette.replace(palette) != palette {
            self.refresh();
        }
    }

    pub(in crate::ui) fn sync_audio(
        &self,
        source: Option<AudioVisualization>,
        playback: VisualizationPlayback,
    ) {
        let state = self.imp();
        let was_visible = self.visualization_visible();
        if state.audio.borrow().as_ref() != source.as_ref() {
            self.stop_audio_motion();
            state.audio.replace(source);
        }
        state.playback.set(playback);
        self.sync_audio_motion();
        if was_visible != self.visualization_visible() {
            self.position_changed();
        }
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn audio_motion_is_neutral(&self) -> bool {
        self.imp().audio_motion.get() == Motion::default()
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn wave_pulse_for_test(&self) -> f32 {
        self.imp().audio_motion.get().pulse
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn wave_glow_for_test(&self) -> f32 {
        self.imp().audio_motion.get().glow
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn audio_motion_idle_for_test(&self) -> bool {
        self.imp().audio_updates.borrow().is_none()
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn static_background_for_test(&self) -> Option<gsk::RenderNode> {
        let state = self.imp();
        state
            .field
            .borrow()
            .as_ref()
            .and_then(|(key, node)| (state.desired_field.get() == Some(*key)).then(|| node.clone()))
    }

    #[cfg(test)]
    pub(in crate::ui::music) fn panel_blur_for_test(&self) -> Option<gsk::RenderNode> {
        self.imp().panel_blur.node()
    }

    pub(super) fn position_changed(&self) {
        if self.is_mapped() {
            self.queue_draw();
        }
    }

    pub(super) fn panel_allocation_changed(&self) {
        if self.is_mapped()
            && self.panel_bounds(self.style_manager().is_high_contrast())
                != self.imp().panel_blur.bounds()
        {
            // The moving panel and the backdrop are siblings in different
            // layers, so allocating the panel alone leaves the blur cached.
            self.queue_draw();
        }
    }

    fn panel_bounds(&self, high_contrast: bool) -> Option<graphene::Rect> {
        let state = self.imp();
        if high_contrast
            || !state
                .player
                .upgrade()
                .is_some_and(|player| player.is_mapped())
        {
            return None;
        }
        let panel = state.panel.upgrade().filter(|panel| panel.is_mapped())?;
        let viewport = state.panel_viewport.upgrade()?;
        let bounds = graphene::Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32);
        panel
            .compute_bounds(self)?
            .intersection(&viewport.compute_bounds(self)?)?
            .intersection(&bounds)
    }

    pub(super) fn needs_palette(&self) -> bool {
        self.is_mapped()
            && (self.imp().mode.get() != NowPlayingBackground::System
                || self.imp().visualization.get() != NowPlayingVisualization::Off)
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
                    view.refresh();
                }
            }
        });
        let contrast = manager.connect_high_contrast_notify({
            let weak = self.downgrade();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.refresh();
                }
            }
        });
        let motion = settings.connect_gtk_enable_animations_notify({
            let weak = self.downgrade();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.refresh();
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
                view.refresh();
            }
        });
        self.imp().toplevel.replace(Some((window, handler)));
    }

    fn unwatch_window(&self) {
        self.stop_audio_motion();
        self.imp().desired_field.set(None);
        self.imp().panel_blur.clear();
        if let Some((window, handler)) = self.imp().toplevel.take() {
            window.disconnect(handler);
        }
    }

    pub(in crate::ui) fn can_animate(&self) -> bool {
        let state = self.imp();
        self.is_mapped()
            && (state.compact.get()
                || state
                    .player
                    .upgrade()
                    .is_some_and(|player| player.is_mapped()))
            && self.settings().is_gtk_enable_animations()
            && !self.style_manager().is_high_contrast()
            && !self
                .imp()
                .toplevel
                .borrow()
                .as_ref()
                .is_some_and(|(window, _)| window.state().contains(gdk::ToplevelState::MINIMIZED))
    }

    fn visualization_visible(&self) -> bool {
        let state = self.imp();
        state.playback.get() != VisualizationPlayback::Inactive
            && state.visualization.get() != NowPlayingVisualization::Off
            && state.audio.borrow().is_some()
            && self.can_animate()
    }

    fn sync_audio_motion(&self) {
        let state = self.imp();
        if !self.visualization_visible() {
            self.stop_audio_motion();
            return;
        }
        if state.playback.get() == VisualizationPlayback::Paused {
            state.subscription.take();
            if state.audio_motion.get() == Motion::default() {
                self.stop_audio_motion();
            }
            return;
        }
        if state.subscription.borrow().is_none() {
            state.subscription.replace(
                state
                    .audio
                    .borrow()
                    .as_ref()
                    .map(AudioVisualization::subscribe),
            );
        }
        if state.audio_updates.borrow().is_some() {
            return;
        }
        let animator = RefCell::new(Animator::default());
        let update = Rc::new(move |view: &Self, now| {
            let state = view.imp();
            let mut animator = animator.borrow_mut();
            if state.playback.get() == VisualizationPlayback::Paused {
                let was_moving = state.audio_motion.get() != Motion::default();
                let motion = animator.rest(now);
                view.set_audio_motion(motion);
                if was_moving && motion == Motion::default() {
                    // Finish outside the currently executing frame/timer callback.
                    let weak = view.downgrade();
                    glib::idle_add_local_once(move || {
                        if let Some(view) = weak.upgrade()
                            && view.imp().playback.get() == VisualizationPlayback::Paused
                            && view.imp().audio_motion.get() == Motion::default()
                        {
                            view.stop_audio_motion();
                        }
                    });
                }
                return;
            }
            let wave_enabled = state.visualization.get() == NowPlayingVisualization::Wave;
            let sample = state
                .subscription
                .borrow()
                .as_ref()
                .and_then(AudioVisualizationSubscription::presented_sample);
            view.set_audio_motion(animator.frame(now, sample, wave_enabled));
        });
        let last_frame = Rc::new(Cell::new(glib::monotonic_time()));
        let frame = self.add_tick_callback({
            let last_frame = Rc::clone(&last_frame);
            let update = Rc::clone(&update);
            move |view, _| {
                let now = glib::monotonic_time();
                last_frame.set(now);
                update(view, now);
                glib::ControlFlow::Continue
            }
        });
        // A compositor can stop the frame clock while a silent backdrop is
        // waiting for audio. Let fresh measurements wake the drawing again.
        let weak = self.downgrade();
        let fallback = glib::timeout_add_local(Duration::from_millis(32), move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let now = glib::monotonic_time();
            if now.saturating_sub(last_frame.get()) >= 50_000 {
                update(&view, now);
            }
            glib::ControlFlow::Continue
        });
        state
            .audio_updates
            .replace(Some(AudioMotionSources { frame, fallback }));
    }

    fn stop_audio_motion(&self) {
        let state = self.imp();
        state.subscription.take();
        if let Some(sources) = state.audio_updates.take() {
            sources.frame.remove();
            sources.fallback.remove();
        }
        self.set_audio_motion(Motion::default());
    }

    fn set_audio_motion(&self, motion: Motion) {
        if self.imp().audio_motion.replace(motion) != motion && self.is_mapped() {
            self.queue_draw();
        }
    }

    fn refresh(&self) {
        let state = self.imp();
        let manager = self.style_manager();
        let next = state
            .palette
            .get()
            .filter(|_| !manager.is_high_contrast())
            .map_or_else(Paint::default, |palette| {
                Paint::from_colors(state.mode.get(), palette.colors(), manager.is_dark())
            });
        if next == Paint::default() {
            state.desired_field.set(None);
            state.field.take();
        }
        self.set_paint(next);
        self.sync_audio_motion();
        if self.is_mapped() {
            self.queue_draw();
        }
    }

    fn snapshot_layers(&self, snapshot: &gtk::Snapshot) {
        let state = self.imp();
        let (width, height) = (self.width(), self.height());
        if width <= 0 || height <= 0 {
            return;
        }
        let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
        let cover = state
            .artwork
            .upgrade()
            .filter(|artwork| artwork.is_mapped())
            .and_then(|artwork| artwork.compute_bounds(self));
        let artwork = cover.unwrap_or_else(|| {
            let side = (bounds.width().min(bounds.height()) * 0.49).min(270.0);
            graphene::Rect::new(
                (bounds.width() - side) * 0.5,
                bounds.height() * 0.43 - side * 0.5,
                side,
                side,
            )
        });
        let appearance = self.style_manager();
        let dark = appearance.is_dark();
        let paint = state.paint.get();
        let motion = state.audio_motion.get();
        let mut panel_source = None;
        if paint != Paint::default() {
            let (base, accent) = self.native_colors(dark);
            let field = Field {
                paint,
                width,
                height,
                scale: self.scale_factor(),
                cover: [
                    (artwork.x() + artwork.width() / 2.0)
                        .round()
                        .clamp(0.0, bounds.width())
                        / bounds.width(),
                    (artwork.y() + artwork.height() / 2.0)
                        .round()
                        .clamp(0.0, bounds.height())
                        / bounds.height(),
                ],
                base,
                accent,
            };
            state.desired_field.set(Some(field));
            let prepared = state
                .field
                .borrow()
                .as_ref()
                .filter(|(key, _)| *key == field)
                .map(|(_, node)| node.clone());
            let ready = prepared.is_some();
            let node = prepared.or_else(|| {
                let fallback = gtk::Snapshot::new();
                snapshot_gradient(&fallback, field, &bounds);
                self.prepare_field();
                fallback.to_node()
            });
            if let Some(node) = node {
                snapshot.append_node(&node);
                panel_source = Some(((field, ready), node));
            }
        }
        if let Some(panel) = self.panel_bounds(appearance.is_high_contrast()) {
            state.panel_blur.snapshot(
                snapshot,
                &bounds,
                panel,
                panel_source.as_ref().map(|(key, node)| (key, node)),
                self.native_colors(dark),
            );
        } else {
            state.panel_blur.clear();
        }
        if self.visualization_visible() {
            let colors = state.palette.get().map_or_else(
                || [self.native_colors(dark).1; 3],
                |palette| {
                    palette
                        .colors()
                        .map(|color| color.channels().map(|byte| f32::from(byte) / 255.0))
                },
            );
            let colors = colors.map(|color| {
                let (base, contrast) = if dark { (0.36, 0.61) } else { (0.06, 0.57) };
                let [r, g, b] = color.map(|channel| base + contrast * channel);
                gdk::RGBA::new(r, g, b, 1.0)
            });
            if state.compact.get() {
                motion.snapshot_compact_spectrum(snapshot, &bounds, &artwork, colors);
                return;
            }
            if let (Some(artwork), Some(area)) = (cover, self.visualization_area(&bounds))
                && artwork.intersection(&area).is_some()
            {
                motion.snapshot(snapshot, state.visualization.get(), &area, &artwork, colors);
            }
        }
    }

    fn visualization_area(&self, bounds: &graphene::Rect) -> Option<graphene::Rect> {
        let state = self.imp();
        let player = state.player.upgrade().filter(|player| player.is_mapped())?;
        let area = player.compute_bounds(self)?.intersection(bounds)?;
        let top = area.y();
        let bottom = area.y() + area.height();
        let bottom = state
            .metadata
            .upgrade()
            .filter(|metadata| metadata.is_mapped())
            .and_then(|metadata| metadata.compute_bounds(self))
            .map_or(bottom, |metadata| bottom.min(metadata.y() - 3.0));
        (bottom > top).then(|| graphene::Rect::new(area.x(), top, area.width(), bottom - top))
    }

    // Named GTK colors mirror the CSS fallback and cover Libadwaita 1.5.
    #[allow(deprecated)]
    fn native_colors(&self, dark: bool) -> ([f32; 3], [f32; 3]) {
        let context = self.style_context();
        let color = |name, fallback| {
            context
                .lookup_color(name)
                .map_or(fallback, |color| [color.red(), color.green(), color.blue()])
        };
        (
            color("window_bg_color", if dark { [0.14; 3] } else { [0.97; 3] }),
            color("accent_bg_color", [0.21, 0.52, 0.89]),
        )
    }

    fn prepare_field(&self) {
        let state = self.imp();
        let Some(field) = state.desired_field.get() else {
            return;
        };
        if state.preparing_field.get()
            || state
                .field
                .borrow()
                .as_ref()
                .is_some_and(|(key, _)| *key == field)
        {
            return;
        }
        state.preparing_field.set(true);
        let weak = self.downgrade();
        glib::MainContext::default().spawn_local(async move {
            let prepared = gio::spawn_blocking(move || field.raster()).await;
            let Some(view) = weak.upgrade() else {
                return;
            };
            let state = view.imp();
            state.preparing_field.set(false);
            if state.desired_field.get() == Some(field) && view.is_mapped() {
                let Ok(raster) = prepared else {
                    return;
                };
                let texture = gdk::MemoryTexture::new(
                    raster.width,
                    raster.height,
                    gdk::MemoryFormat::R8g8b8a8,
                    &glib::Bytes::from_owned(raster.rgba),
                    raster.width as usize * 4,
                );
                // The node and its pixels are reused on every audio frame.
                let bounds = graphene::Rect::new(0.0, 0.0, field.width as f32, field.height as f32);
                let node = gsk::TextureNode::new(&texture, &bounds);
                state.field.replace(Some((field, node.upcast())));
                view.queue_draw();
            } else {
                // A resize or palette change keeps only the newest request.
                view.prepare_field();
            }
        });
    }

    fn set_paint(&self, paint: Paint) {
        let previous = self.imp().paint.replace(paint);
        if previous == paint {
            return;
        }
        let has_artwork_colors = paint != Paint::default();
        if has_artwork_colors != (previous != Paint::default())
            && let Some(layers) = self.parent()
        {
            let class = "music-now-playing-artwork-background";
            if has_artwork_colors {
                layers.add_css_class(class);
            } else {
                layers.remove_css_class(class);
            }
        }
    }
}

fn snapshot_gradient(snapshot: &gtk::Snapshot, field: Field, bounds: &graphene::Rect) {
    let (width, height) = (bounds.width(), bounds.height());
    let stops = |tint: Tint| {
        std::array::from_fn::<_, 9, _>(|index| {
            let offset = index as f32 / 8.0;
            tint.stop(offset, gradient::falloff(offset))
        })
    };
    if field.paint.wash.opacity > 0.0 {
        snapshot.append_linear_gradient(
            bounds,
            &graphene::Point::new(width * 0.27, 0.0),
            &graphene::Point::new(width * 0.63, height * 0.96),
            &stops(field.paint.wash),
        );
    }
    let radials = [field.paint.cover, field.paint.opposite, field.paint.lower];
    for ((tint, [x, y]), [rx, ry]) in radials
        .into_iter()
        .zip(gradient::centers(field.cover))
        .zip(gradient::radii())
    {
        if tint.opacity > 0.0 {
            snapshot.append_radial_gradient(
                bounds,
                &graphene::Point::new(width * x, height * y),
                width * rx,
                height * ry,
                0.0,
                1.0,
                &stops(tint),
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
}
