// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent, recoverable appearance preferences.

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccentMode {
    #[default]
    System,
    Adaptive,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NavigationPosition {
    #[default]
    Top,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NavigationPresentation {
    #[default]
    Auto,
    Icons,
    Labels,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InfoPanelPosition {
    #[default]
    Right,
    Left,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayerBarLayout {
    #[default]
    Standard,
    Compact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterfaceDensity {
    #[default]
    Standard,
    Compact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingBackground {
    #[default]
    System,
    Gradient,
    Glow,
    Atmosphere,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingVisualization {
    #[default]
    #[serde(alias = "static")]
    Off,
    #[serde(alias = "audio-reactive")]
    Wave,
    Spectrum,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingWaveSync {
    #[default]
    All,
    Bass,
    Mid,
    Treble,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingLayout {
    #[default]
    Auto,
    #[serde(alias = "horizontal")]
    Vertical,
}

/// An opaque, bounded sRGB color. The settings file uses #rrggbb, without alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccentColor([u8; 3]);

impl AccentColor {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self([red, green, blue])
    }

    pub const fn channels(self) -> [u8; 3] {
        self.0
    }
}

impl Default for AccentColor {
    fn default() -> Self {
        Self::new(0x35, 0x84, 0xe4)
    }
}

impl TryFrom<String> for AccentColor {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let bytes = value.as_bytes();
        if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
            return Err("expected an opaque sRGB color in #rrggbb notation");
        }
        let component = |start| u8::from_str_radix(&value[start..start + 2], 16).unwrap();
        Ok(Self::new(component(1), component(3), component(5)))
    }
}

impl From<AccentColor> for String {
    fn from(value: AccentColor) -> Self {
        let [red, green, blue] = value.channels();
        format!("#{red:02x}{green:02x}{blue:02x}")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Personalization {
    #[serde(deserialize_with = "preference_or_default")]
    pub accent_mode: AccentMode,
    #[serde(deserialize_with = "preference_or_default")]
    pub custom_accent: AccentColor,
    #[serde(deserialize_with = "preference_or_default")]
    pub navigation_position: NavigationPosition,
    #[serde(deserialize_with = "preference_or_default")]
    pub navigation_presentation: NavigationPresentation,
    #[serde(deserialize_with = "preference_or_default")]
    pub info_panel_position: InfoPanelPosition,
    #[serde(deserialize_with = "preference_or_default")]
    pub player_bar_layout: PlayerBarLayout,
    #[serde(deserialize_with = "preference_or_default")]
    pub interface_density: InterfaceDensity,
    #[serde(deserialize_with = "preference_or_default")]
    pub now_playing_background: NowPlayingBackground,
    #[serde(
        alias = "now_playing_motion",
        deserialize_with = "preference_or_default"
    )]
    pub now_playing_visualization: NowPlayingVisualization,
    #[serde(deserialize_with = "preference_or_default")]
    pub now_playing_wave_sync: NowPlayingWaveSync,
    #[serde(deserialize_with = "preference_or_default")]
    pub mini_player_visualization: bool,
    #[serde(deserialize_with = "preference_or_default")]
    pub now_playing_layout: NowPlayingLayout,
}

impl Personalization {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A bad appearance value must not discard the surrounding preferences or the
/// remembered-login deletion barrier. The enclosing file is already bounded.
pub(super) fn preference_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}
