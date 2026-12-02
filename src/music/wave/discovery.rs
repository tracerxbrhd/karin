// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, service-advertised discovery and catalog radio selectors.

use super::{
    MusicError, MusicService, SearchBinding, SeedWire, WaveSource, catalog_id, read_body_bounded,
    settings::{SettingsWire, WaveSettingCategory, WaveTuning},
};
use crate::{music::Envelope, session::AccessToken};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    collections::HashSet,
    hash::{Hash, Hasher},
};

const MAX_DIRECTORY_BODY: usize = 4 * 1024 * 1024;
const MAX_SCENARIOS: usize = 600;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StationKind {
    Activity,
    Genre,
    MicroGenre,
    QueryVibe,
}

impl StationKind {
    fn parse(kind: &str) -> Option<Self> {
        match kind {
            "activity" => Some(Self::Activity),
            "genre" => Some(Self::Genre),
            "micro-genre" => Some(Self::MicroGenre),
            "query-2-vibe" => Some(Self::QueryVibe),
            _ => None,
        }
    }

    fn seed(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Genre => "genre",
            Self::MicroGenre => "micro-genre",
            Self::QueryVibe => "query-2-vibe",
        }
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
    Recommendation,
}

#[derive(Clone)]
pub(crate) struct WaveScenario {
    station: WaveStation,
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
            StationKind::Activity => WaveScenarioKind::Activity,
            StationKind::Genre | StationKind::MicroGenre => WaveScenarioKind::Genre,
            StationKind::QueryVibe => WaveScenarioKind::Recommendation,
        }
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
    pub(crate) tag: String,
    pub(crate) source: WaveSource,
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
struct StationWire {
    id: SeedWire,
    name: Option<String>,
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
            || kind == StationKind::QueryVibe && catalog_id(&tag).is_none()
        {
            return None;
        }
        let title = self.name.as_deref()?.trim();
        if title.is_empty() || title.len() > 240 || title.chars().any(char::is_control) {
            return None;
        }
        Some(WaveScenario {
            station: WaveStation {
                kind,
                tag,
                title: title.to_owned(),
            },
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
                .map(|(index, (title, tag))| {
                    let mut tuning = WaveTuning::default();
                    tuning.choose(&group, index + 1);
                    WaveMood {
                        title: title.to_owned(),
                        tag: tag.to_owned(),
                        source: tuning.into_source(),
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
            .partition(|station| station.id.kind.as_deref() == Some("micro-genre"));
        let mut seen = HashSet::new();
        let scenarios = contexts
            .chain(dash)
            .chain(stations)
            .chain(microgenres)
            .filter_map(StationWire::into_scenario)
            .filter(|scenario| seen.insert(scenario.station.clone()))
            .take(MAX_SCENARIOS)
            .collect();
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
