// SPDX-License-Identifier: GPL-3.0-or-later
//! Public Yandex Music pages and the exact catalog routes Karin can open.

const ORIGIN: &str = "https://music.yandex.ru";
const LAUNCH_ORIGIN: &str = "karin-music://catalog";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogLink {
    Track(u64),
    AlbumTrack { album: u64, track: u64 },
    Album(u64),
}

impl CatalogLink {
    pub fn parse(input: &str) -> Option<Self> {
        if input.len() > 2048
            || input
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b'\\')
        {
            return None;
        }
        let path = [ORIGIN, "https://music.yandex.com", LAUNCH_ORIGIN]
            .into_iter()
            .find_map(|origin| input.strip_prefix(origin)?.strip_prefix('/'))?;
        // Compare the original path before any URL library can turn dot and
        // encoded segments into a different route. Keep only typed IDs.
        let path = path.split(['?', '#']).next()?;
        let path = path.strip_suffix('/').unwrap_or(path);
        let mut segments = path.split('/');
        match (
            segments.next()?,
            public_id(segments.next()?)?,
            segments.next(),
        ) {
            ("track", track, None) => Some(Self::Track(track)),
            ("album", album, None) => Some(Self::Album(album)),
            ("album", album, Some("track")) => {
                let track = public_id(segments.next()?)?;
                segments
                    .next()
                    .is_none()
                    .then_some(Self::AlbumTrack { album, track })
            }
            _ => None,
        }
    }

    /// The only URI sent over GApplication activation. Original URL
    /// parameters and fragments stay outside the running instance.
    pub fn launch_uri(self) -> String {
        let path = match self {
            Self::Track(track) => format!("track/{track}"),
            Self::AlbumTrack { album, track } => format!("album/{album}/track/{track}"),
            Self::Album(album) => format!("album/{album}"),
        };
        format!("{LAUNCH_ORIGIN}/{path}")
    }
}

fn public_id(id: &str) -> Option<u64> {
    if id.len() > 20 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse::<u64>().ok().filter(|id| *id != 0)
}

/// The first-party player routes both `/track/{id}` and an album's track page.
/// Use the album URL when its independently validated identifier is available.
pub fn track(track_id: &str, album_id: Option<&str>) -> Option<String> {
    let track_id = public_id(track_id)?;
    Some(match album_id.and_then(public_id) {
        Some(album_id) => format!("{ORIGIN}/album/{album_id}/track/{track_id}"),
        None => format!("{ORIGIN}/track/{track_id}"),
    })
}

/// Build a link for external presence only when catalog album metadata is
/// present. A collection selector may qualify the track with that same album.
pub(crate) fn catalog_track(track_id: &str, album_id: &str) -> Option<String> {
    let album_id = public_id(album_id)?;
    let track_id = match track_id.split_once(':') {
        Some((track, album)) if public_id(album) == Some(album_id) => track,
        Some(_) => return None,
        None => track_id,
    };
    Some(format!(
        "{ORIGIN}/album/{album_id}/track/{}",
        public_id(track_id)?
    ))
}

pub fn album(album_id: &str) -> Option<String> {
    Some(format!("{ORIGIN}/album/{}", public_id(album_id)?))
}

pub fn artist(artist_id: &str) -> Option<String> {
    Some(format!("{ORIGIN}/artist/{}", public_id(artist_id)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_catalog_links_have_exact_origins_and_numeric_routes() {
        use CatalogLink::*;
        for (input, expected) in [
            (
                "https://music.yandex.ru/track/42?utm_source=copy",
                Track(42),
            ),
            ("https://music.yandex.com/album/9/#title", Album(9)),
            (
                "https://music.yandex.ru/album/9/track/0042",
                AlbumTrack {
                    album: 9,
                    track: 42,
                },
            ),
            ("karin-music://catalog/album/9", Album(9)),
        ] {
            assert_eq!(CatalogLink::parse(input), Some(expected));
            assert_eq!(CatalogLink::parse(&expected.launch_uri()), Some(expected));
            assert!(!expected.launch_uri().contains(['?', '#']));
        }
        for input in [
            "http://music.yandex.ru/track/42",
            "https://music.yandex.ru.evil.example/track/42",
            "https://music.yandex.ru@example.org/track/42",
            "https://someone@music.yandex.ru/track/42",
            "https://music.yandex.ru:443/track/42",
            "https://music.yandex.ru/users/name/playlists/1",
            "https://music.yandex.ru/artist/1",
            "https://music.yandex.ru//track/42",
            "https://music.yandex.ru/album/1/../track/42",
            "https://music.yandex.ru/track/%34%32",
            "https://music.yandex.ru/track/42/extra",
            "https://music.yandex.ru/track/0",
            "https://music.yandex.ru/track/18446744073709551616",
            "https://music.yandex.ru/track/42\n",
            "karin-music://other/track/42",
            "file:///home/music/track/42",
        ] {
            assert_eq!(CatalogLink::parse(input), None, "{input:?}");
        }
        assert!(CatalogLink::parse(&format!("{}/track/42?{}", ORIGIN, "a".repeat(2048))).is_none());
    }

    #[test]
    fn canonical_public_pages_never_admit_a_supplied_url_or_account_path() {
        assert_eq!(
            track("2816", Some("1039")).as_deref(),
            Some("https://music.yandex.ru/album/1039/track/2816")
        );
        assert_eq!(
            track("2816", None).as_deref(),
            Some("https://music.yandex.ru/track/2816")
        );
        assert_eq!(
            album("1039").as_deref(),
            Some("https://music.yandex.ru/album/1039")
        );
        assert_eq!(
            artist("289674").as_deref(),
            Some("https://music.yandex.ru/artist/289674")
        );
        for value in [
            "",
            "0",
            "1:2",
            "+1",
            " 1",
            "１",
            "18446744073709551616",
            "../users/1",
            "1?oauth=private",
            "https://storage.example/audio",
        ] {
            assert!(track(value, Some("1039")).is_none());
            assert!(album(value).is_none());
            assert!(artist(value).is_none());
        }
        assert_eq!(track("2816", Some("7?token=private")), track("2816", None));
    }
}
