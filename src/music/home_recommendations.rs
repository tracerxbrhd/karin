// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-bound recommendations and ranked chart previews.

use super::{
    ArtistCreditWire, Id, MusicError, MusicService, SearchPlaylist, SearchPlaylistDisplay,
    SearchPlaylistIdentity, Track, TrackWire, artist_names, cover_template, display_credits,
    display_text, search_playlist_from_wire, track_from_wire,
};
use crate::{artwork::CoverArt, session::AccessToken};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeSet;

const BLOCKS: &str = "personalplaylists,new-releases,new-playlists";
const MAX_CARDS: usize = 24;
const MAX_CHART_TRACKS: usize = 100;

#[derive(Default)]
pub(crate) struct DiscoveryRecommendations {
    pub(crate) personal: Vec<HomeRecommendation>,
    pub(crate) releases: Vec<HomeRecommendation>,
    pub(crate) editorial: Vec<HomeRecommendation>,
}

pub(crate) struct DiscoveryChart {
    pub(crate) playlist: SearchPlaylist,
    pub(crate) tracks: Vec<DiscoveryChartTrack>,
}

pub(crate) struct DiscoveryChartTrack {
    pub(crate) track: Track,
    pub(crate) position: usize,
    pub(crate) progress: Option<DiscoveryChartProgress>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiscoveryChartProgress {
    Up,
    Down,
    Same,
    New,
}

#[derive(Clone)]
pub(crate) enum HomeRecommendation {
    Album {
        id: String,
        title: String,
        artists: Vec<String>,
        cover: Option<CoverArt>,
    },
    Playlist(SearchPlaylist),
}

impl HomeRecommendation {
    pub(crate) fn title(&self) -> &str {
        match self {
            Self::Album { title, .. } => title,
            Self::Playlist(playlist) => &playlist.title,
        }
    }

    pub(crate) fn cover(&self) -> Option<&CoverArt> {
        match self {
            Self::Album { cover, .. } => cover.as_ref(),
            Self::Playlist(playlist) => playlist.cover.as_ref(),
        }
    }

    fn key(&self) -> (&str, &str, &str) {
        match self {
            Self::Album { id, .. } => ("album", id, ""),
            Self::Playlist(playlist) => ("playlist", &playlist.id.owner, &playlist.id.kind),
        }
    }
}

#[derive(Deserialize)]
struct Landing {
    blocks: Vec<Box<RawValue>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shelf {
    Personal,
    Releases,
    Editorial,
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: String,
    entities: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct Entity {
    #[serde(rename = "type")]
    kind: String,
    data: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Album {
    id: Id,
    #[serde(default, deserialize_with = "display_text")]
    title: Option<String>,
    #[serde(default, deserialize_with = "display_credits")]
    artists: Vec<ArtistCreditWire>,
    #[serde(default, deserialize_with = "cover_template")]
    cover_uri: Option<CoverArt>,
    available: Option<bool>,
}

#[derive(Deserialize)]
struct GeneratedPlaylist {
    ready: bool,
    data: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct ChartLanding {
    chart: Box<RawValue>,
}

#[derive(Deserialize)]
struct ChartPlaylist {
    #[serde(default, deserialize_with = "display_credits")]
    tracks: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct ChartTrack {
    track: TrackWire,
    chart: ChartPosition,
}

#[derive(Deserialize)]
struct ChartPosition {
    position: usize,
    #[serde(default, deserialize_with = "display_text")]
    progress: Option<String>,
}

fn positive_id(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|id| id > 0)
        && !value.starts_with('0')
}

fn playlist(raw: &RawValue) -> Option<SearchPlaylist> {
    let identity: SearchPlaylistIdentity = serde_json::from_str(raw.get()).ok()?;
    let display: SearchPlaylistDisplay = serde_json::from_str(raw.get()).ok()?;
    if !display.title.as_deref().is_some_and(valid_title) {
        return None;
    }
    let playlist = search_playlist_from_wire(identity, display).ok()?;
    (positive_id(&playlist.id.owner) && positive_id(&playlist.id.kind)).then_some(playlist)
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= 240 && !title.chars().any(char::is_control)
}

impl Entity {
    fn card(self, shelf: Shelf) -> Option<HomeRecommendation> {
        match (shelf, self.kind.as_str()) {
            (Shelf::Releases, "album") => {
                let album: Album = serde_json::from_str(self.data.get()).ok()?;
                let title = album.title.filter(|title| valid_title(title))?;
                (album.available != Some(false) && positive_id(&album.id.0)).then_some(
                    HomeRecommendation::Album {
                        id: album.id.0,
                        title,
                        artists: artist_names(album.artists).unwrap_or_default(),
                        cover: album.cover_uri,
                    },
                )
            }
            (Shelf::Editorial, "playlist") => {
                playlist(&self.data).map(HomeRecommendation::Playlist)
            }
            (Shelf::Personal, "personal-playlist") => {
                let generated: GeneratedPlaylist = serde_json::from_str(self.data.get()).ok()?;
                generated.ready.then_some(())?;
                playlist(&generated.data?).map(HomeRecommendation::Playlist)
            }
            _ => None,
        }
    }
}

impl Landing {
    fn cards(self) -> impl Iterator<Item = (Shelf, HomeRecommendation)> {
        self.blocks
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<Block>(raw.get()).ok())
            .filter_map(|block| {
                let shelf = match block.kind.as_str() {
                    "personal-playlists" => Shelf::Personal,
                    "new-releases" => Shelf::Releases,
                    "new-playlists" => Shelf::Editorial,
                    _ => return None,
                };
                Some((shelf, block))
            })
            .flat_map(|(shelf, block)| {
                block.entities.into_iter().filter_map(move |raw| {
                    let card = serde_json::from_str::<Entity>(raw.get())
                        .ok()?
                        .card(shelf)?;
                    Some((shelf, card))
                })
            })
    }

    fn flat(self) -> Vec<HomeRecommendation> {
        let mut seen = BTreeSet::new();
        self.cards()
            .map(|(_, card)| card)
            .filter(|card| {
                let (kind, first, second) = card.key();
                seen.insert((kind.to_owned(), first.to_owned(), second.to_owned()))
            })
            .take(MAX_CARDS)
            .collect()
    }

    fn sections(self) -> DiscoveryRecommendations {
        let mut recommendations = DiscoveryRecommendations::default();
        let mut seen = BTreeSet::new();
        for (shelf, card) in self.cards() {
            let cards = match shelf {
                Shelf::Personal => &mut recommendations.personal,
                Shelf::Releases => &mut recommendations.releases,
                Shelf::Editorial => &mut recommendations.editorial,
            };
            if cards.len() < MAX_CARDS {
                let (kind, first, second) = card.key();
                if seen.insert((shelf, kind.to_owned(), first.to_owned(), second.to_owned())) {
                    cards.push(card);
                }
            }
        }
        recommendations
    }
}

impl ChartLanding {
    fn preview(self) -> Result<DiscoveryChart, MusicError> {
        let playlist = playlist(&self.chart).ok_or(MusicError::InvalidResponse)?;
        let payload: ChartPlaylist =
            serde_json::from_str(self.chart.get()).map_err(|_| MusicError::InvalidResponse)?;
        let mut ranked = payload
            .tracks
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<ChartTrack>(raw.get()).ok())
            .filter(|entry| entry.chart.position > 0)
            .collect::<Vec<_>>();
        ranked.sort_by_key(|entry| entry.chart.position);
        let mut positions = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let tracks = ranked
            .into_iter()
            .filter_map(|entry| {
                let track = track_from_wire(entry.track).ok()?;
                let position = entry.chart.position;
                if positions.contains(&position) || !ids.insert(track.id.clone()) {
                    return None;
                }
                positions.insert(position);
                let progress = match entry.chart.progress.as_deref() {
                    Some("up") => Some(DiscoveryChartProgress::Up),
                    Some("down") => Some(DiscoveryChartProgress::Down),
                    Some("same") => Some(DiscoveryChartProgress::Same),
                    Some("new") => Some(DiscoveryChartProgress::New),
                    _ => None,
                };
                Some(DiscoveryChartTrack {
                    track,
                    position,
                    progress,
                })
            })
            .take(MAX_CHART_TRACKS)
            .collect();
        Ok(DiscoveryChart { playlist, tracks })
    }
}

impl MusicService {
    pub(crate) fn home_recommendations(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<HomeRecommendation>, MusicError> {
        self.recommendation_landing(token).map(Landing::flat)
    }

    pub(crate) fn discovery_recommendations(
        &self,
        token: &AccessToken,
    ) -> Result<DiscoveryRecommendations, MusicError> {
        self.recommendation_landing(token).map(Landing::sections)
    }

    pub(crate) fn discovery_chart(
        &self,
        token: &AccessToken,
    ) -> Result<DiscoveryChart, MusicError> {
        let account = self.search_binding(token)?;
        let landing: ChartLanding = self.get(token, &["landing3", "chart"], &[])?;
        self.check_search_binding(token, &account)?;
        landing.preview()
    }

    fn recommendation_landing(&self, token: &AccessToken) -> Result<Landing, MusicError> {
        let account = self.search_binding(token)?;
        if !positive_id(&account.uid) {
            return Err(MusicError::InvalidResponse);
        }
        let landing: Landing = self.get(
            token,
            &["landing3"],
            &[("blocks", BLOCKS), ("eitherUserId", &account.uid)],
        )?;
        self.check_search_binding(token, &account)?;
        Ok(landing)
    }
}
