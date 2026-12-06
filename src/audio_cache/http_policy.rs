// SPDX-License-Identifier: GPL-3.0-or-later
//! Bind the shared cache policy to the resolver's admitted source.

pub(crate) use kore::cache_policy::http::*;

impl CacheSource for crate::playback::RemotePlaybackSource {
    fn cache_identity(&self) -> SourceIdentity {
        SourceIdentity {
            uri_hash: self.http_cache_uri_hash(),
            resource_hash: self.http_cache_resource_hash(),
            binding: self.http_cache_binding(),
        }
    }
}

#[cfg(test)]
mod tests;
