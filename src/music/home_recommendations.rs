// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-bound Home cards from the service landing resource.

use super::{
    Id, MusicError, MusicService, SearchPlaylist, SearchPlaylistDisplay, SearchPlaylistIdentity,
    cover_template, display_text, search_playlist_from_wire,
};
use crate::{artwork::CoverArt, session::AccessToken};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeSet;

const BLOCKS: &str = "personalplaylists,new-releases,new-playlists";
const MAX_CARDS: usize = 24;

#[derive(Clone)]
pub(crate) enum HomeRecommendation {
    Album {
        id: String,
        title: String,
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
    #[serde(default, deserialize_with = "cover_template")]
    cover_uri: Option<CoverArt>,
    available: Option<bool>,
}

#[derive(Deserialize)]
struct GeneratedPlaylist {
    ready: bool,
    data: Option<Box<RawValue>>,
}

fn positive_id(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|id| id > 0)
        && !value.starts_with('0')
}

fn playlist(raw: &RawValue) -> Option<HomeRecommendation> {
    let identity: SearchPlaylistIdentity = serde_json::from_str(raw.get()).ok()?;
    let display: SearchPlaylistDisplay = serde_json::from_str(raw.get()).ok()?;
    if !display.title.as_deref().is_some_and(valid_title) {
        return None;
    }
    let playlist = search_playlist_from_wire(identity, display).ok()?;
    (positive_id(&playlist.id.owner) && positive_id(&playlist.id.kind))
        .then_some(HomeRecommendation::Playlist(playlist))
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= 240 && !title.chars().any(char::is_control)
}

impl Entity {
    fn card(self, block: &str) -> Option<HomeRecommendation> {
        match (block, self.kind.as_str()) {
            ("new-releases", "album") => {
                let album: Album = serde_json::from_str(self.data.get()).ok()?;
                let title = album.title.filter(|title| valid_title(title))?;
                (album.available != Some(false) && positive_id(&album.id.0)).then_some(
                    HomeRecommendation::Album {
                        id: album.id.0,
                        title,
                        cover: album.cover_uri,
                    },
                )
            }
            ("new-playlists", "playlist") => playlist(&self.data),
            ("personal-playlists", "personal-playlist") => {
                let generated: GeneratedPlaylist = serde_json::from_str(self.data.get()).ok()?;
                generated.ready.then_some(())?;
                playlist(&generated.data?)
            }
            _ => None,
        }
    }
}

impl Landing {
    fn cards(self) -> Vec<HomeRecommendation> {
        let mut seen = BTreeSet::new();
        self.blocks
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<Block>(raw.get()).ok())
            .flat_map(|block| {
                block.entities.into_iter().filter_map(move |raw| {
                    serde_json::from_str::<Entity>(raw.get())
                        .ok()?
                        .card(&block.kind)
                })
            })
            .filter(|card| {
                let (kind, first, second) = card.key();
                seen.insert((kind.to_owned(), first.to_owned(), second.to_owned()))
            })
            .take(MAX_CARDS)
            .collect()
    }
}

impl MusicService {
    pub(crate) fn home_recommendations(
        &self,
        token: &AccessToken,
    ) -> Result<Vec<HomeRecommendation>, MusicError> {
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
        Ok(landing.cards())
    }
}
