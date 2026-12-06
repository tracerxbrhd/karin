// SPDX-License-Identifier: GPL-3.0-or-later
//! Linux integration for the shared Yandex Music service.

pub use kore::music::*;

pub mod cache_codec;

#[cfg(test)]
pub mod library_index {
    pub use kore::music::library_index::*;

    pub(crate) mod tests;
}

pub(crate) fn new_service() -> Result<MusicService, MusicError> {
    MusicService::new().map(localize_account_fallback)
}

pub(crate) fn application_fixture_service(
    origin: &crate::application_fixture::Origin,
) -> MusicService {
    localize_account_fallback(MusicService::for_application_fixture(origin.url().as_str()))
}

fn localize_account_fallback(service: MusicService) -> MusicService {
    service.with_account_fallback(crate::credentials::saved_account_fallback_name)
}
