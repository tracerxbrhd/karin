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

pub use kore::visuals::{AccentColor, NowPlayingBackground, NowPlayingVisualization};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingLayout {
    #[default]
    Auto,
    #[serde(alias = "horizontal")]
    Vertical,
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
