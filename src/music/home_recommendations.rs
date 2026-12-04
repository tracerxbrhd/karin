// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-bound recommendations and ranked chart previews.

use super::{
    ArtistCreditWire, Envelope, Id, MusicError, MusicService, PlaylistId, SearchPlaylist,
    SearchPlaylistDisplay, SearchPlaylistIdentity, Track, TrackReference, TrackWire, artist_names,
    cover_object, cover_template, display_credits, display_text, read_body,
    search_playlist_from_wire, track_from_wire,
};
use crate::{artwork::CoverArt, session::AccessToken};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeSet;

const BLOCKS: &str = "personalplaylists,new-releases,new-playlists";
const MAX_CARDS: usize = 24;
const MAX_CHART_TRACKS: usize = 100;
const MAX_MIXES: usize = 12;
const TRACK_SOURCE_COUNT: usize = 2;
const TRACKS_PER_SOURCE: usize = 4;
const TRACKS_SCANNED_PER_SOURCE: usize = 12;

#[derive(Default)]
pub(crate) struct DiscoveryRecommendations {
    pub(crate) personal: Vec<HomeRecommendation>,
    pub(crate) releases: Vec<HomeRecommendation>,
    pub(crate) editorial: Vec<HomeRecommendation>,
    pub(crate) tracks: Vec<Track>,
}

pub(crate) struct DiscoveryMix {
    pub(crate) title: String,
    pub(crate) cover: CoverArt,
    pub(crate) destination: DiscoveryMixDestination,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DiscoveryMixDestination {
    Tag(String),
    Genre,
    Mood,
    Activity,
    Epoch,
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
    #[serde(default, deserialize_with = "cover_object")]
    cover: Option<CoverArt>,
    available: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseBlock {
    new_releases: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct ReleaseItem {
    album: Album,
    #[serde(default, deserialize_with = "display_credits")]
    artists: Vec<ArtistCreditWire>,
    #[serde(default, deserialize_with = "cover_object")]
    cover: Option<CoverArt>,
}

#[derive(Deserialize)]
struct GeneratedPlaylist {
    ready: bool,
    data: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct GeneratedTracks {
    #[serde(default, deserialize_with = "display_credits")]
    tracks: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct MixLanding {
    items: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct MixWire {
    title: String,
    covers: Vec<Box<RawValue>>,
    action: MixActionWire,
}

#[derive(Deserialize)]
struct MixActionWire {
    weblink: String,
}

#[derive(Deserialize)]
struct PlaylistTag {
    ids: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct PlaylistTagId {
    uid: Id,
    kind: Id,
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

pub(super) fn discovery_cover(raw: &str) -> Option<CoverArt> {
    // Rotor setting art also uses a fixed /orig rendition in this CDN folder.
    // Keep conversion local to discovery and pass it through CoverArt validation.
    let address = raw.strip_prefix("https://").unwrap_or(raw);
    if let Some(resource) = address
        .strip_prefix("avatars.yandex.net/get-music-misc/")
        .or_else(|| address.strip_prefix("avatars.mds.yandex.net/get-music-misc/"))
        .and_then(|path| path.strip_suffix("/orig"))
    {
        return CoverArt::parse(&format!("avatars.yandex.net/get-music-misc/{resource}/%%"));
    }
    CoverArt::parse(raw)
}

fn valid_mix_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

impl DiscoveryMixDestination {
    fn from_weblink(link: &str) -> Option<Self> {
        let path = link.strip_prefix("https://music.yandex.ru").unwrap_or(link);
        match path {
            "/landing/music_genres" => Some(Self::Genre),
            "/landing/music_moods" => Some(Self::Mood),
            "/landing/music_activities" => Some(Self::Activity),
            "/landing/music_epochs" => Some(Self::Epoch),
            _ => {
                let tag = path
                    .strip_prefix("/tag/")
                    .filter(|tag| valid_mix_tag(tag))?;
                Some(Self::Tag(tag.to_owned()))
            }
        }
    }
}

impl MixLanding {
    fn cards(self) -> Vec<DiscoveryMix> {
        let mut seen = BTreeSet::new();
        self.items
            .into_iter()
            .filter_map(|raw| {
                let item: Entity = serde_json::from_str(raw.get()).ok()?;
                if item.kind != "mix" {
                    return None;
                }
                let mix: MixWire = serde_json::from_str(item.data.get()).ok()?;
                if !valid_title(&mix.title) {
                    return None;
                }
                let destination = DiscoveryMixDestination::from_weblink(&mix.action.weblink)?;
                let cover = mix.covers.iter().find_map(|raw| {
                    let uri: &str = serde_json::from_str(raw.get()).ok()?;
                    discovery_cover(uri)
                })?;
                seen.insert(destination.clone()).then_some(DiscoveryMix {
                    title: mix.title,
                    cover,
                    destination,
                })
            })
            .take(MAX_MIXES)
            .collect()
    }
}

impl Entity {
    fn card(self, shelf: Shelf) -> Option<HomeRecommendation> {
        match (shelf, self.kind.as_str()) {
            (Shelf::Releases, "album") => {
                let album: Album = serde_json::from_str(self.data.get()).ok()?;
                album.into_card()
            }
            (Shelf::Editorial, "playlist") => {
                playlist(&self.data).map(HomeRecommendation::Playlist)
            }
            (Shelf::Personal, "personal-playlist") => {
                playlist(&self.generated_data()?).map(HomeRecommendation::Playlist)
            }
            _ => None,
        }
    }

    fn generated_data(&self) -> Option<Box<RawValue>> {
        let generated: GeneratedPlaylist = serde_json::from_str(self.data.get()).ok()?;
        generated.ready.then_some(generated.data).flatten()
    }
}

impl Album {
    fn into_card(self) -> Option<HomeRecommendation> {
        let title = self.title.filter(|title| valid_title(title))?;
        (self.available != Some(false) && positive_id(&self.id.0)).then_some(
            HomeRecommendation::Album {
                id: self.id.0,
                title,
                artists: artist_names(self.artists).unwrap_or_default(),
                cover: self.cover_uri.or(self.cover),
            },
        )
    }
}

impl GeneratedTracks {
    fn playable(self) -> impl Iterator<Item = Track> {
        self.tracks
            .into_iter()
            .take(TRACKS_SCANNED_PER_SOURCE)
            .filter_map(|raw| serde_json::from_str::<TrackReference>(raw.get()).ok())
            .filter_map(|entry| {
                let track = track_from_wire(entry.track?).ok()?;
                let same_track = track.id == entry.id.0
                    || entry
                        .album_id
                        .is_some_and(|album| track.id == format!("{}:{}", entry.id.0, album.0));
                (track.available && same_track).then_some(track)
            })
    }
}

impl ReleaseBlock {
    fn cards(self) -> Vec<HomeRecommendation> {
        let mut seen = BTreeSet::new();
        self.new_releases
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<ReleaseItem>(raw.get()).ok())
            .filter_map(|item| {
                let mut album = item.album;
                if album.artists.is_empty() {
                    album.artists = item.artists;
                }
                album.cover = item.cover.or(album.cover);
                let id = album.id.0.clone();
                let card = album.into_card()?;
                seen.insert(id).then_some(card)
            })
            .take(MAX_CARDS)
            .collect()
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
        let mut recommendations = DiscoveryRecommendations {
            tracks: self.embedded_tracks(),
            ..DiscoveryRecommendations::default()
        };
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

    fn embedded_tracks(&self) -> Vec<Track> {
        let mut seen = BTreeSet::new();
        self.blocks
            .iter()
            .filter_map(|raw| serde_json::from_str::<Block>(raw.get()).ok())
            .filter(|block| block.kind == "personal-playlists")
            .flat_map(|block| block.entities)
            .filter_map(|raw| serde_json::from_str::<Entity>(raw.get()).ok())
            .filter(|entity| entity.kind == "personal-playlist")
            .filter_map(|entity| {
                let raw = entity.generated_data()?;
                playlist(&raw)?;
                serde_json::from_str::<GeneratedTracks>(raw.get()).ok()
            })
            .filter(|generated| !generated.tracks.is_empty())
            .take(TRACK_SOURCE_COUNT)
            .flat_map(|generated| {
                generated
                    .playable()
                    .filter(|track| seen.insert(track.id.clone()))
                    .take(TRACKS_PER_SOURCE)
                    .collect::<Vec<_>>()
            })
            .collect()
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

    pub(crate) fn discovery_personal_releases(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<HomeRecommendation>, MusicError> {
        let account = self.search_binding(token)?;
        let response = self.request_response(token, &["landing-blocks", "new-releases"], &[], None);
        let body = match response {
            Err(MusicError::Http(204)) => {
                self.check_search_binding(token, &account)?;
                return Ok(Vec::new());
            }
            result => read_body(result?)?,
        };
        self.check_search_binding(token, &account)?;
        let releases = serde_json::from_slice::<ReleaseBlock>(&body)
            .or_else(|_| {
                serde_json::from_slice::<Envelope<ReleaseBlock>>(&body)
                    .map(|envelope| envelope.result)
            })
            .map_err(|_| MusicError::InvalidResponse)?;
        Ok(releases.cards())
    }

    pub(crate) fn discovery_tracks(
        &self,
        token: &AccessToken,
        personal: &[HomeRecommendation],
    ) -> Result<Vec<Track>, MusicError> {
        let account = self.search_binding(token)?;
        let mut tracks = Vec::new();
        let mut seen = BTreeSet::new();
        let mut unavailable = None;
        let mut loaded = false;
        for id in personal
            .iter()
            .filter_map(|card| match card {
                HomeRecommendation::Playlist(playlist) => Some(&playlist.id),
                HomeRecommendation::Album { .. } => None,
            })
            .take(TRACK_SOURCE_COUNT)
        {
            let preview = self.recommendation_playlist_tracks(token, id);
            self.check_search_binding(token, &account)?;
            match preview {
                Ok(preview) => {
                    loaded = true;
                    tracks.extend(
                        preview
                            .playable()
                            .filter(|track| seen.insert(track.id.clone()))
                            .take(TRACKS_PER_SOURCE),
                    );
                }
                Err(error) => {
                    unavailable.get_or_insert(error);
                }
            }
        }
        match unavailable {
            Some(error) if !loaded => Err(error),
            _ => Ok(tracks),
        }
    }

    fn recommendation_playlist_tracks(
        &self,
        token: &AccessToken,
        id: &PlaylistId,
    ) -> Result<GeneratedTracks, MusicError> {
        if !positive_id(&id.owner) || !positive_id(&id.kind) {
            return Err(MusicError::InvalidInput);
        }
        let size = TRACKS_SCANNED_PER_SOURCE.to_string();
        let query = [
            ("richTracks", "true"),
            ("page", "0"),
            ("pageSize", size.as_str()),
        ];
        self.get(token, &["users", &id.owner, "playlists", &id.kind], &query)
    }

    pub(crate) fn discovery_mixes(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<DiscoveryMix>, MusicError> {
        let account = self.search_binding(token)?;
        // This newer landing endpoint sends its items at the top level.
        let response = self.request_response(
            token,
            &["landing", "block", "mixes"],
            &[("fullList", "true")],
            None,
        )?;
        let body = read_body(response)?;
        self.check_search_binding(token, &account)?;
        let landing: MixLanding =
            serde_json::from_slice(&body).map_err(|_| MusicError::InvalidResponse)?;
        Ok(landing.cards())
    }

    pub(crate) fn discovery_mix_playlists(
        &self,
        token: &AccessToken,
        tag: &str,
    ) -> Result<Vec<HomeRecommendation>, MusicError> {
        if !valid_mix_tag(tag) {
            return Err(MusicError::InvalidInput);
        }
        let account = self.search_binding(token)?;
        let tagged: PlaylistTag = self.get(token, &["tags", tag, "playlist-ids"], &[])?;
        self.check_search_binding(token, &account)?;
        let mut seen = BTreeSet::new();
        let ids = tagged
            .ids
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<PlaylistTagId>(raw.get()).ok())
            .filter(|id| positive_id(&id.uid.0) && positive_id(&id.kind.0))
            .map(|id| format!("{}:{}", id.uid.0, id.kind.0))
            .filter(|id| seen.insert(id.clone()))
            .take(MAX_CARDS)
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let raw: Vec<Box<RawValue>> = self.get(
            token,
            &["playlists", "list"],
            &[("playlist-ids", &ids.join(","))],
        )?;
        self.check_search_binding(token, &account)?;
        let mut matches = std::collections::BTreeMap::new();
        for playlist in raw.into_iter().filter_map(|raw| playlist(&raw)) {
            let key = format!("{}:{}", playlist.id.owner, playlist.id.kind);
            if seen.contains(&key) {
                matches.entry(key).or_insert(playlist);
            }
        }
        Ok(ids
            .iter()
            .filter_map(|id| matches.remove(id).map(HomeRecommendation::Playlist))
            .collect())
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
