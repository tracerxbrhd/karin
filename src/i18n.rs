// SPDX-License-Identifier: GPL-3.0-or-later
//! Presentation strings follow the desktop's message language.

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Language {
    English,
    #[default]
    Russian,
}

fn preferred_language<'a>(names: impl IntoIterator<Item = &'a str>) -> Language {
    names
        .into_iter()
        .find_map(|name| match name.split(['_', '-', '.', '@']).next() {
            Some("en") => Some(Language::English),
            Some("ru") => Some(Language::Russian),
            _ => None,
        })
        .unwrap_or_default()
}

fn language() -> Language {
    static LANGUAGE: OnceLock<Language> = OnceLock::new();
    *LANGUAGE.get_or_init(|| {
        let names = gtk::glib::language_names();
        preferred_language(names.iter().map(|name| name.as_str()))
    })
}

pub(crate) fn is_english() -> bool {
    language() == Language::English
}

#[derive(Clone, Copy)]
pub(crate) struct Text {
    russian: &'static str,
    english: &'static str,
}

impl Text {
    pub(crate) const fn new(russian: &'static str, english: &'static str) -> Self {
        Self { russian, english }
    }

    pub(crate) fn get(self) -> &'static str {
        if is_english() {
            self.english
        } else {
            self.russian
        }
    }
}

macro_rules! tr {
    ($ru:expr, $en:expr $(,)?) => {
        $crate::i18n::Text::new($ru, $en).get()
    };
}
pub(crate) use tr;

// Keep both templates compile-time checked, including the names interpolated
// from the caller. The selected template is the only one formatted.
macro_rules! tr_format {
    ($ru:literal, $en:literal $(, $($args:tt)*)?) => {
        if $crate::i18n::is_english() {
            format!($en $(, $($args)*)?)
        } else {
            format!($ru $(, $($args)*)?)
        }
    };
}
pub(crate) use tr_format;

pub(crate) fn auth_error(error: crate::auth::AuthError) -> String {
    use crate::auth::AuthError;

    if !is_english() {
        return error.to_string();
    }
    let message = match error {
        AuthError::OfflineFixture => "Network sign-in is disabled in this local UI fixture.",
        AuthError::MusicPermissionUnavailable => {
            "Karin is waiting for permission to sign in to Yandex Music."
        }
        AuthError::Configuration => "Could not prepare secure sign-in. Try again.",
        AuthError::Cancelled => "Sign-in canceled.",
        AuthError::Expired => "Sign-in timed out. Start again.",
        AuthError::StateMismatch | AuthError::InvalidCallback => {
            "Could not verify the sign-in response. Start again."
        }
        AuthError::Denied => "Sign-in permission was denied.",
        AuthError::Rejected => "The service rejected the sign-in request.",
        AuthError::Network => "Could not reach the sign-in service.",
        AuthError::Timeout => "The sign-in service timed out.",
        AuthError::ResponseTooLarge | AuthError::InvalidResponse => {
            "The service returned an unsupported response."
        }
        AuthError::UntrustedNavigation => {
            "Karin blocked navigation outside the permitted sign-in page."
        }
        AuthError::BrowserLoad => {
            "Could not load the sign-in page. Check your connection and try again."
        }
        AuthError::BrowserTls => "Could not verify the secure connection to the sign-in page.",
        AuthError::BrowserProcess => "The sign-in window closed unexpectedly. Try again.",
        AuthError::BrowserSessionRead => "Could not read the session from this sign-in window.",
        AuthError::BrowserSessionMissing => {
            "Yandex did not return a session to exchange for a Music token. Start sign-in again."
        }
        AuthError::SessionStateMissing => {
            "Yandex Music omitted verification state. Karin stopped the session exchange."
        }
        AuthError::SessionStateMismatch => {
            "Yandex Music returned different verification state. Karin stopped the session exchange."
        }
        AuthError::TokenExchange { status, category } => {
            return format!(
                "Yandex rejected the exchange for a Music token. · HTTP {status} · {category:?}"
            );
        }
        AuthError::TokenNetwork => {
            "Could not reach OAuth to exchange the browser session for a Music token."
        }
        AuthError::TokenTimeout => "The OAuth request for a Music token timed out.",
        AuthError::TokenMalformed => {
            "OAuth returned an unsupported response for the Music token exchange."
        }
        AuthError::TokenExpired => "OAuth issued an expired Music token. Start sign-in again.",
    };
    message.to_owned()
}

pub(crate) fn track_count(count: u64) -> String {
    count_text(count, ["трек", "трека", "треков"], ["track", "tracks"])
}

pub(crate) fn count_text(count: u64, russian: [&str; 3], english: [&str; 2]) -> String {
    let word = plural_word(language(), count, russian, english);
    format!("{count} {word}")
}

fn plural_word<'a>(
    language: Language,
    count: u64,
    russian: [&'a str; 3],
    english: [&'a str; 2],
) -> &'a str {
    if language == Language::English {
        if count == 1 { english[0] } else { english[1] }
    } else if (11..=14).contains(&(count % 100)) {
        russian[2]
    } else {
        match count % 10 {
            1 => russian[0],
            2..=4 => russian[1],
            _ => russian[2],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_supported_language_or_russian_fallback() {
        assert_eq!(preferred_language(["C.UTF-8", "C"]), Language::Russian);
        assert_eq!(preferred_language(["fr_FR", "C"]), Language::Russian);
        assert_eq!(preferred_language(["en_GB.UTF-8", "en"]), Language::English);
        assert_eq!(preferred_language(["ru", "en"]), Language::Russian);
        assert_eq!(preferred_language(["fr", "en-US"]), Language::English);
    }

    #[test]
    fn plural_forms_match_russian_and_english_counts() {
        let word = |language, count| {
            plural_word(
                language,
                count,
                ["трек", "трека", "треков"],
                ["track", "tracks"],
            )
        };
        for (count, russian, english) in [
            (0, "треков", "tracks"),
            (1, "трек", "track"),
            (2, "трека", "tracks"),
            (11, "треков", "tracks"),
            (21, "трек", "tracks"),
            (112, "треков", "tracks"),
        ] {
            assert_eq!(word(Language::Russian, count), russian);
            assert_eq!(word(Language::English, count), english);
        }
    }
}
