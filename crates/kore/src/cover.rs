// SPDX-License-Identifier: GPL-3.0-or-later
//! Validated provider cover templates and public render URLs.

use std::{fmt, sync::OnceLock};

use reqwest::Url;

static REJECTION_OBSERVER: OnceLock<fn()> = OnceLock::new();

/// Install an optional diagnostic observer. Only the fact of rejection is reported.
pub fn observe_rejections(observer: fn()) {
    let _ = REJECTION_OBSERVER.set(observer);
}

/// A validated public image template, never an arbitrary network address.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CoverArt(String);

impl CoverArt {
    /// Music may omit the scheme. Normalize exact public CDN aliases before
    /// making a request or constructing a cache key. Only a numeric revision
    /// on custom-playlist covers is accepted after the size placeholder.
    pub fn parse(raw: &str) -> Option<Self> {
        let parsed = Self::parse_validated(raw);
        if parsed.is_none()
            && let Some(observer) = REJECTION_OBSERVER.get()
        {
            observer();
        }
        parsed
    }

    fn parse_validated(raw: &str) -> Option<Self> {
        if raw.len() > 1024 || !raw.is_ascii() {
            return None;
        }
        let address = raw
            .strip_prefix("https://")
            .or_else(|| raw.strip_prefix("//"))
            .unwrap_or(raw);
        let path = address
            .strip_prefix("avatars.yandex.net/")
            .or_else(|| address.strip_prefix("avatars.mds.yandex.net/"))?;
        let (template, revision) = path
            .split_once('?')
            .map_or((path, None), |(template, revision)| {
                (template, Some(revision))
            });
        let resource = template.strip_suffix("/%%")?;
        let segments: Vec<_> = resource.split('/').collect();
        if !(2..=12).contains(&segments.len())
            || segments.iter().any(|segment| {
                segment.is_empty()
                    || segment.len() > 256
                    || *segment == "."
                    || *segment == ".."
                    || !segment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
        {
            return None;
        }
        if let Some(revision) = revision
            && (segments.first().copied() != Some("get-music-user-playlist")
                || revision.is_empty()
                || revision.len() > 20
                || !revision.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return None;
        }
        Some(Self(revision.map_or_else(
            || resource.to_owned(),
            |revision| format!("{resource}?{revision}"),
        )))
    }

    pub fn url(&self, pixels: u16) -> Option<Url> {
        let (resource, revision) = self.parts();
        // CDN rendition names are a service contract, not the memory/cache
        // bucket. The published square renditions are 200, 400 and 1000;
        // locally decoded/cache pixels remain bounded to 128, 256 and 512.
        let rendition = wire_pixels(pixels);
        let mut url = Url::parse(&format!(
            "https://avatars.yandex.net/{resource}/{rendition}x{rendition}"
        ))
        .ok()?;
        url.set_query(revision);
        Some(url)
    }

    /// The exact key used by the existing v1 private raster cache.
    pub fn cache_identifier(&self) -> &str {
        &self.0
    }

    fn parts(&self) -> (&str, Option<&str>) {
        self.0
            .split_once('?')
            .map_or((self.0.as_str(), None), |(resource, revision)| {
                (resource, Some(revision))
            })
    }

    /// Only public catalog cover images can leave Karin for Discord. Keep
    /// custom playlist templates and all query parameters within the app.
    pub fn public_track_image(&self) -> Option<String> {
        let (resource, revision) = self.parts();
        if revision.is_some() || !resource.starts_with("get-music-content/") {
            return None;
        }
        self.url(512).map(Into::into)
    }

    /// Canonical already-validated public artwork template for typed metadata
    /// records. It cannot contain credentials, arbitrary parameters or media
    /// addresses; only the validated numeric playlist revision is retained.
    pub fn cache_template(&self) -> String {
        let (resource, revision) = self.parts();
        revision.map_or_else(
            || format!("https://avatars.yandex.net/{resource}/%%"),
            |revision| format!("https://avatars.yandex.net/{resource}/%%?{revision}"),
        )
    }
}

impl fmt::Debug for CoverArt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CoverArt([redacted])")
    }
}

fn wire_pixels(decoded_bucket: u16) -> u16 {
    match decoded_bucket {
        ..=128 => 200,
        129..=256 => 400,
        _ => 1000,
    }
}
