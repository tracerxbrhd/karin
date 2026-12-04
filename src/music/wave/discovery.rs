// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, service-advertised discovery and catalog radio selectors.

use super::{
    MusicError, MusicService, SearchBinding, SeedWire, WaveSource, catalog_id, read_body_bounded,
    settings::{SettingsWire, WaveSettingCategory, WaveTuning},
};
use crate::{
    artwork::CoverArt,
    music::{Envelope, home_recommendations::discovery_cover},
    session::AccessToken,
};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
};

const MAX_DIRECTORY_BODY: usize = 4 * 1024 * 1024;
const MAX_SCENARIOS: usize = 600;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StationKind {
    Activity,
    Genre,
    MicroGenre,
    Mood,
    Epoch,
    MixActivity,
    MixGenre,
    MixMicroGenre,
    MixMood,
    QueryVibe,
}

impl StationKind {
    fn parse(kind: &str) -> Option<Self> {
        match kind {
            "activity" => Some(Self::Activity),
            "genre" => Some(Self::Genre),
            "micro-genre" => Some(Self::MicroGenre),
            "mood" => Some(Self::Mood),
            "epoch" => Some(Self::Epoch),
            "mix-by-activity" => Some(Self::MixActivity),
            "mix-by-genre" => Some(Self::MixGenre),
            "mix-by-micro-genre" => Some(Self::MixMicroGenre),
            "mix-by-mood" => Some(Self::MixMood),
            "query-2-vibe" => Some(Self::QueryVibe),
            _ => None,
        }
    }

    fn seed(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Genre => "genre",
            Self::MicroGenre => "micro-genre",
            Self::Mood => "mood",
            Self::Epoch => "epoch",
            Self::MixActivity => "mix-by-activity",
            Self::MixGenre => "mix-by-genre",
            Self::MixMicroGenre => "mix-by-micro-genre",
            Self::MixMood => "mix-by-mood",
            Self::QueryVibe => "query-2-vibe",
        }
    }

    fn expects_numeric_tag(self) -> bool {
        matches!(
            self,
            Self::QueryVibe
                | Self::MixActivity
                | Self::MixGenre
                | Self::MixMicroGenre
                | Self::MixMood
        )
    }
}

/// An advertised selector. Its private fields prevent callers from inventing seeds.
#[derive(Clone)]
pub struct WaveStation {
    kind: StationKind,
    tag: String,
    title: String,
}

impl WaveStation {
    pub(super) fn seed(&self) -> (&'static str, String) {
        (self.kind.seed(), self.tag.clone())
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }
}

impl PartialEq for WaveStation {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.tag == other.tag
    }
}

impl Eq for WaveStation {}

impl Hash for WaveStation {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
        self.tag.hash(state);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaveScenarioKind {
    Activity,
    Genre,
    Mood,
    Epoch,
    Recommendation,
}

#[derive(Clone)]
pub(crate) struct WaveScenario {
    station: WaveStation,
    cover: Option<CoverArt>,
}

impl WaveScenario {
    pub(crate) fn id(&self) -> String {
        format!("{}:{}", self.station.kind.seed(), self.station.tag)
    }

    pub(crate) fn title(&self) -> &str {
        self.station.title()
    }

    pub(crate) fn kind(&self) -> WaveScenarioKind {
        match self.station.kind {
            StationKind::Activity | StationKind::MixActivity => WaveScenarioKind::Activity,
            StationKind::Genre
            | StationKind::MicroGenre
            | StationKind::MixGenre
            | StationKind::MixMicroGenre => WaveScenarioKind::Genre,
            StationKind::Mood | StationKind::MixMood => WaveScenarioKind::Mood,
            StationKind::Epoch => WaveScenarioKind::Epoch,
            StationKind::QueryVibe => WaveScenarioKind::Recommendation,
        }
    }

    pub(crate) fn cover(&self) -> Option<&CoverArt> {
        self.cover.as_ref()
    }

    pub(crate) fn source(&self) -> WaveSource {
        WaveSource::Station(self.station.clone())
    }
}

pub(crate) struct WaveDiscovery {
    pub(crate) scenarios: Vec<WaveScenario>,
    pub(crate) moods: Vec<WaveMood>,
    pub(crate) catalogue_partial: bool,
}

pub(crate) struct WaveMood {
    pub(crate) title: String,
    pub(crate) source: WaveSource,
    pub(crate) cover: Option<CoverArt>,
}

#[derive(Deserialize)]
struct BlockWire {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    items: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct DashboardWire {
    stations: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct StationItem {
    station: StationWire,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StationWire {
    id: SeedWire,
    name: Option<String>,
    icon: Option<Value>,
    full_image_url: Option<Value>,
}

impl StationWire {
    fn into_scenario(self) -> Option<WaveScenario> {
        let kind = StationKind::parse(self.id.kind.as_deref()?)?;
        let tag = self.id.tag?;
        if tag.is_empty()
            || tag.len() > 96
            || !tag
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || kind.expects_numeric_tag() && catalog_id(&tag).is_none()
        {
            return None;
        }
        let title = self.name.as_deref()?.trim();
        if title.is_empty() || title.len() > 240 || title.chars().any(char::is_control) {
            return None;
        }
        let cover = [
            self.full_image_url.as_ref(),
            self.icon.as_ref().and_then(|icon| icon.get("imageUrl")),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(discovery_cover);
        Some(WaveScenario {
            station: WaveStation {
                kind,
                tag,
                title: title.to_owned(),
            },
            cover,
        })
    }
}

fn station_rows(rows: Vec<Box<RawValue>>) -> impl Iterator<Item = StationWire> {
    rows.into_iter()
        .filter_map(|raw| serde_json::from_str::<StationItem>(raw.get()).ok())
        .map(|item| item.station)
}

impl MusicService {
    pub(crate) fn personal_wave_discovery(
        &self,
        token: &AccessToken,
    ) -> Result<WaveDiscovery, MusicError> {
        let binding = self.search_binding(token)?;
        let mut settings = self.read_personal_wave_settings(token);
        self.check_search_binding(token, &binding)?;
        let dashboard = self.get::<DashboardWire>(token, &["rotor", "stations", "dashboard"], &[]);
        self.check_search_binding(token, &binding)?;
        let directory = self.wave_station_directory(token);
        self.check_search_binding(token, &binding)?;

        let catalogue_partial = settings.is_err() || dashboard.is_err() || directory.is_err();
        if let (Err(settings), Err(_), Err(_)) = (&settings, &dashboard, &directory) {
            return Err(*settings);
        }
        let mood_group = settings
            .as_mut()
            .map(SettingsWire::take_groups)
            .unwrap_or_default()
            .into_iter()
            .find(|group| matches!(group.category(), WaveSettingCategory::Mood));
        let moods = mood_group.map_or_else(Vec::new, |group| {
            group
                .choices()
                .enumerate()
                .map(|(index, (title, _))| {
                    let mut tuning = WaveTuning::default();
                    tuning.choose(&group, index + 1);
                    WaveMood {
                        title: title.to_owned(),
                        source: tuning.into_source(),
                        cover: group.cover(index).cloned(),
                    }
                })
                .collect()
        });
        let contexts = settings
            .into_iter()
            .filter_map(|settings| settings.blocks)
            .filter_map(|blocks| serde_json::from_str::<Vec<Box<RawValue>>>(blocks.get()).ok())
            .flatten()
            .filter_map(|raw| serde_json::from_str::<BlockWire>(raw.get()).ok())
            .filter(|block| block.kind == "contexts")
            .flat_map(|block| block.items)
            .filter_map(|raw| serde_json::from_str::<StationWire>(raw.get()).ok());
        let dash = dashboard
            .into_iter()
            .flat_map(|wire| station_rows(wire.stations));
        // Directory order is the provider's order. Promote full genres ahead of
        // microgenres if the response contains more than our UI budget.
        let (microgenres, stations): (Vec<_>, Vec<_>) = directory
            .into_iter()
            .flat_map(station_rows)
            .partition(|station| {
                matches!(
                    station.id.kind.as_deref(),
                    Some("micro-genre" | "mix-by-micro-genre")
                )
            });
        let mut positions = HashMap::new();
        let mut scenarios: Vec<WaveScenario> = Vec::new();
        for scenario in contexts
            .chain(dash)
            .chain(stations)
            .chain(microgenres)
            .filter_map(StationWire::into_scenario)
        {
            if let Some(position) = positions.get(&scenario.station).copied() {
                let existing: &mut WaveScenario = &mut scenarios[position];
                if existing.cover.is_none() {
                    existing.cover = scenario.cover;
                }
            } else if scenarios.len() < MAX_SCENARIOS {
                positions.insert(scenario.station.clone(), scenarios.len());
                scenarios.push(scenario);
            }
        }
        Ok(WaveDiscovery {
            scenarios,
            moods,
            catalogue_partial,
        })
    }

    fn wave_station_directory(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<Box<RawValue>>, MusicError> {
        // This directory includes thousands of unrelated metadata fields in
        // the full representation and is about 2.4 MiB. General requests keep
        // the existing 1 MiB cap.
        let response = self.request_response(token, &["rotor", "stations", "list"], &[], None)?;
        let body = read_body_bounded(response, MAX_DIRECTORY_BODY)?;
        serde_json::from_slice::<Envelope<Vec<Box<RawValue>>>>(&body)
            .map(|envelope| envelope.result)
            .map_err(|_| MusicError::InvalidResponse)
    }

    pub(super) fn confirms_catalog_station(
        &self,
        token: &AccessToken,
        binding: &SearchBinding,
        kind: &str,
        tag: &str,
    ) -> Result<bool, MusicError> {
        let seed = format!("{kind}:{tag}");
        let result: Vec<Box<RawValue>> =
            self.get(token, &["rotor", "station", &seed, "info"], &[])?;
        self.check_search_binding(token, binding)?;
        Ok(station_rows(result).any(|station| {
            station.id.kind.as_deref() == Some(kind) && station.id.tag.as_deref() == Some(tag)
        }))
    }
}
