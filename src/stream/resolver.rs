// SPDX-License-Identifier: GPL-3.0-or-later
//! Fresh, account-bound legacy MP3 resolution for the shared player.

use std::{fmt, time::Instant};

use gtk::glib::{Checksum, ChecksumType};

use super::*;
use crate::playback::{RemotePlaybackSource, permitted_media_host};
use crate::settings::AudioQuality;

// This fixed checksum prefix is part of the public legacy delivery protocol.
const LEGACY_CHECKSUM_PREFIX: &[u8] = b"XGRlBW9FXlekgbPrRHuSiA";
// Local admission freshness, deliberately conservative. It does not interpret
// XML `ts` or claim an authoritative server expiry / renew playback rights.
const SOURCE_FRESHNESS: Duration = Duration::from_secs(60);

/// Constructible only in this resolver after the descriptor has passed the
/// existing legacy URI validation. This names a file/encoding, not immutable
/// bytes and not a provider entitlement. No path or signing data is retained.
pub(crate) struct HttpResourceIdentity {
    request: [u8; 32],
    locator: [u8; 32],
    binding: crate::audio_cache::http_policy::ResourceBinding,
    bitrate: u32,
}

impl HttpResourceIdentity {
    #[cfg(test)]
    fn from_validated_descriptor(
        parts: &xml::LegacyParts,
        bitrate: u32,
        uri: &str,
        logical: Option<[u8; 32]>,
    ) -> Self {
        Self::from_selected_descriptor(
            parts,
            bitrate,
            uri,
            logical,
            identity_hash(
                b"Karin selected MP3 encoding v1\0",
                &[b"audio/mpeg;codec=mp3", &bitrate.to_be_bytes()],
            ),
            1,
        )
    }

    fn from_selected_descriptor(
        parts: &xml::LegacyParts,
        bitrate: u32,
        uri: &str,
        logical: Option<[u8; 32]>,
        variant: [u8; 32],
        schema: u8,
    ) -> Self {
        let host = parts.host.to_ascii_lowercase();
        let bitrate_bytes = bitrate.to_be_bytes();
        // Retain the v1 locator recipe so existing complete records remain
        // candidates. Locator changes are not assertions about changed bytes.
        let locator = identity_hash(
            b"Karin resolved legacy MP3 file locator v1\0",
            &[
                b"https",
                host.as_bytes(),
                parts.path.as_bytes(),
                b"audio/mpeg;codec=mp3",
                &bitrate_bytes,
            ],
        );
        let binding = crate::audio_cache::http_policy::ResourceBinding {
            logical,
            host: identity_hash(b"Karin MP3 authority v1\0", &[b"https", host.as_bytes()]),
            path: identity_hash(b"Karin MP3 descriptor path v1\0", &[parts.path.as_bytes()]),
            variant,
            schema,
        };
        let mut request = ring::digest::Context::new(&ring::digest::SHA256);
        request.update(b"Karin private HTTP media request v1\0");
        request.update(uri.as_bytes());
        let mut request_hash = [0; 32];
        request_hash.copy_from_slice(request.finish().as_ref());
        Self {
            request: request_hash,
            locator,
            binding,
            bitrate,
        }
    }

    pub(crate) fn bitrate(&self) -> u32 {
        self.bitrate
    }

    pub(crate) fn hash(&self) -> [u8; 32] {
        self.locator
    }
    pub(crate) fn request_hash(&self) -> [u8; 32] {
        self.request
    }
    pub(crate) fn binding(&self) -> crate::audio_cache::http_policy::ResourceBinding {
        self.binding
    }

    #[cfg(test)]
    pub(crate) fn for_test_object(
        host: &str,
        path: &str,
        bitrate: u32,
        timestamp: &str,
        descriptor: &str,
    ) -> Self {
        let mut identity = Self::for_test(host, path, bitrate, timestamp);
        identity.binding.logical =
            logical_descriptor_object(&Url::parse(descriptor).expect("synthetic descriptor URL"));
        identity
    }

    #[cfg(test)]
    pub(crate) fn for_test(host: &str, path: &str, bitrate: u32, timestamp: &str) -> Self {
        let body = format!(
            "<download-info><host>{host}</host><path>{path}</path><ts>{timestamp}</ts><s>synthetic-private-value</s></download-info>"
        );
        let parts = xml::parse(body.as_bytes()).expect("synthetic descriptor");
        let uri = legacy_uri(&parts).expect("synthetic admitted provider URI");
        Self::from_validated_descriptor(&parts, bitrate, &uri, None)
    }
}

fn identity_hash(domain: &[u8], components: &[&[u8]]) -> [u8; 32] {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    context.update(domain);
    for component in components {
        context.update(&(component.len() as u64).to_be_bytes());
        context.update(component);
    }
    let mut result = [0; 32];
    result.copy_from_slice(context.finish().as_ref());
    result
}

fn selected_variant(bitrate: u32, gain: Option<bool>) -> [u8; 32] {
    let gain = match gain {
        None => b"unknown".as_slice(),
        Some(false) => b"unapplied".as_slice(),
        Some(true) => b"applied".as_slice(),
    };
    identity_hash(
        b"Karin selected full MP3 encoding v2\0",
        &[b"audio/mpeg;codec=mp3", &bitrate.to_be_bytes(), gain],
    )
}

/// A fresh authenticated API selection, before resolving its temporary CDN
/// location. A logical object plus encoding is not an immutable byte digest:
/// local reuse additionally needs the saved response's valid reuse policy and
/// integrity. The private descriptor URL is never serialized or displayed.
pub(crate) struct PreparedAudioOffer {
    url: Url,
    bitrate: u32,
    logical: Option<[u8; 32]>,
    variant: [u8; 32],
    session: crate::music::MusicSessionBinding,
    report: DeliveryReport,
    expires_at: Instant,
}

impl fmt::Debug for PreparedAudioOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PreparedAudioOffer([redacted])")
    }
}

impl PreparedAudioOffer {
    pub(crate) fn bitrate(&self) -> u32 {
        self.bitrate
    }

    /// The original process-only admission deadline; local preparation must
    /// not extend it while waiting for disk work or the GTK/worker handoff.
    pub(crate) fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub(crate) fn cache_identity(
        &self,
    ) -> Option<crate::audio_cache::http_policy::ApplicationIdentity> {
        // Preserve online support for an offer whose optional bitrate is
        // absent, but do not claim an identified cached quality for it.
        if self.bitrate == 0 {
            return None;
        }
        self.logical.map(
            |logical| crate::audio_cache::http_policy::ApplicationIdentity {
                logical,
                variant: self.variant,
                schema: 2,
            },
        )
    }

    /// Recheck the exact accepted account generation, token, cancellation and
    /// original offer deadline after disk/network work and before local use.
    pub(crate) fn validate(
        &self,
        service: &MusicService,
        token: &AccessToken,
        cancellation: &DeliveryCancellation,
    ) -> Result<(), DeliveryReport> {
        let category = if cancellation.cancelled(token) {
            Some(DeliveryCategory::Cancelled)
        } else if service.validate_binding(token, &self.session).is_err() {
            Some(DeliveryCategory::SessionRequired)
        } else if Instant::now() >= self.expires_at {
            Some(DeliveryCategory::SourceExpired)
        } else {
            None
        };
        match category {
            Some(category) => Err(DeliveryReport {
                stage: DeliveryStage::Resolution,
                category,
                ..self.report
            }),
            None => Ok(()),
        }
    }

    pub(crate) fn is_current(
        &self,
        service: &MusicService,
        token: &AccessToken,
        cancellation: &DeliveryCancellation,
    ) -> bool {
        self.validate(service, token, cancellation).is_ok()
    }
}

/// The published MDS proxy looks up a logical object from the descriptor
/// request's namespace/group/file path. Its XML host/path are physical placement
/// and may be rewritten by regional delivery. Keep the complete opaque path;
/// neither a basename nor the legacy MD5 address checksum identifies bytes.
#[cfg(test)]
fn logical_descriptor_object(url: &Url) -> Option<[u8; 32]> {
    logical_descriptor_object_at(url, None)
}

fn logical_descriptor_object_at(url: &Url, fixture_origin: Option<&Url>) -> Option<[u8; 32]> {
    let trusted = url.scheme() == "https"
        && url.host_str() == Some("storage.mds.yandex.net")
        && url.port_or_known_default() == Some(443)
        || fixture_origin.is_some_and(|origin| url.origin() == origin.origin());
    #[cfg(test)]
    let trusted = trusted
        || (url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some_and(|port| port != 0));
    if !trusted
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path();
    let mut parts = path.strip_prefix('/')?.split('/');
    if !matches!(
        parts.next()?,
        "get-download-info" | "download-info" | "file-download-info"
    ) {
        return None;
    }
    let object = parts.collect::<Vec<_>>();
    if object.len() < 2
        || object
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return None;
    }
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    context.update(b"Karin MDS logical descriptor object v1\0");
    let mut component = |value: &[u8]| {
        context.update(&(value.len() as u64).to_be_bytes());
        context.update(value);
    };
    component(url.origin().ascii_serialization().as_bytes());
    component(path.as_bytes());
    let (mut sign, mut timestamp) = (false, false);
    for pair in url.query().into_iter().flat_map(|query| query.split('&')) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        match name {
            "sign" => {
                if sign || value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return None;
                }
                sign = true;
            }
            "ts" => {
                if timestamp
                    || value.is_empty()
                    || value.len() > 32
                    || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return None;
                }
                timestamp = true;
            }
            // Keep unknown names, escapes, pair ordering and duplicates exactly.
            // Their semantics do not belong to the known authentication wrapper.
            _ => component(pair.as_bytes()),
        }
    }
    // The published wrapper is a credential pair. A lone similarly named
    // parameter is not assumed to be transient object-independent signing.
    if sign != timestamp {
        return None;
    }
    let mut result = [0; 32];
    result.copy_from_slice(context.finish().as_ref());
    Some(result)
}

#[derive(Clone)]
pub struct StreamResolver {
    transport: DeliveryProbe,
    media_fixture_origin: Option<Url>,
    quality: AudioQuality,
}

impl fmt::Debug for StreamResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StreamResolver([redacted])")
    }
}

impl StreamResolver {
    pub fn new() -> Result<Self, DeliveryReport> {
        Ok(Self {
            transport: DeliveryProbe::new()?,
            media_fixture_origin: None,
            quality: AudioQuality::default(),
        })
    }

    pub(crate) fn with_audio_quality(mut self, quality: AudioQuality) -> Self {
        self.quality = quality;
        self
    }

    /// Resolve only after an explicit user playback action. Existing Music
    /// validation is token-bound; no credential or caller-supplied URL enters
    /// the descriptor or media requests. Run on a bounded worker, never GTK.
    pub fn resolve(
        &self,
        service: &MusicService,
        token: &AccessToken,
        track_id: &str,
        cancellation: &DeliveryCancellation,
    ) -> Result<RemotePlaybackSource, DeliveryReport> {
        let offer = self.prepare_offer(service, token, track_id, cancellation)?;
        self.resolve_offer(service, token, offer, cancellation)
    }

    /// Check current authenticated delivery access and select the exact full
    /// MP3 variant before consulting AudioCache. This small API request does
    /// not request XML, create a signed media URI, or contact the CDN.
    pub(crate) fn prepare_offer(
        &self,
        service: &MusicService,
        token: &AccessToken,
        track_id: &str,
        cancellation: &DeliveryCancellation,
    ) -> Result<PreparedAudioOffer, DeliveryReport> {
        // Start before requesting offers: descriptor latency and a local-file
        // check must not reset the legacy offer's original admission deadline.
        self.prepare_offer_until(
            service,
            token,
            track_id,
            cancellation,
            Instant::now() + SOURCE_FRESHNESS,
        )
    }

    /// Only a previously stored HTTP candidate needs this extra request. First
    /// play remains the existing resolution followed immediately by GStreamer.
    /// This method checks metadata only and is called on the resolution worker.
    pub(crate) fn revalidate_http(
        &self,
        remote: &RemotePlaybackSource,
        stored: &crate::audio_cache::http_policy::Metadata,
        token: &AccessToken,
        cancellation: &DeliveryCancellation,
    ) -> Result<crate::audio_cache::http_policy::Validation, crate::audio_cache::http_policy::Reason>
    {
        super::revalidation::revalidate(&self.transport.client, remote, stored, token, cancellation)
    }

    /// One bounded credential-free full response for a selected-source cache
    /// job. Its worker owns cancellation and complete staged publication; the
    /// player lifecycle does not own this request and no bytes are joined.
    pub(crate) fn download_response(
        &self,
        remote: &RemotePlaybackSource,
        token: &AccessToken,
        cancellation: &DeliveryCancellation,
    ) -> Result<(Response, crate::audio_cache::http_policy::ResponsePolicy), super::DownloadError>
    {
        super::download::response(&self.transport.client, remote, token, cancellation)
    }

    #[cfg(test)]
    fn resolve_until(
        &self,
        service: &MusicService,
        token: &AccessToken,
        track_id: &str,
        cancellation: &DeliveryCancellation,
        expires_at: Instant,
    ) -> Result<RemotePlaybackSource, DeliveryReport> {
        let offer = self.prepare_offer_until(service, token, track_id, cancellation, expires_at)?;
        self.resolve_offer(service, token, offer, cancellation)
    }

    fn prepare_offer_until(
        &self,
        service: &MusicService,
        token: &AccessToken,
        track_id: &str,
        cancellation: &DeliveryCancellation,
        expires_at: Instant,
    ) -> Result<PreparedAudioOffer, DeliveryReport> {
        if Instant::now() >= expires_at {
            return Err(DeliveryReport {
                stage: DeliveryStage::Resolution,
                ..DeliveryReport::new(DeliveryCategory::SourceExpired, None)
            });
        }
        if cancellation.cancelled(token) {
            return Err(DeliveryReport::new(DeliveryCategory::Cancelled, None));
        }
        let session = service
            .bind_session(token)
            .map_err(|_| DeliveryReport::new(DeliveryCategory::SessionRequired, None))?;
        let (body, status) =
            self.transport
                .delivery_info(service, token, track_id, cancellation)?;
        let mut report = classify(&body, status);
        let envelope = serde_json::from_slice::<Envelope>(&body).map_err(|_| report)?;
        if envelope.result.len() > MAX_OPTIONS {
            report.category = DeliveryCategory::ResponseTooLarge;
            return Err(report);
        }
        if envelope.result.is_empty() {
            report.category = DeliveryCategory::NoDeliveryOptions;
            return Err(report);
        }
        let (url, bitrate, gain) = self
            .select_mp3_details(envelope.result)
            .map_err(|category| DeliveryReport { category, ..report })?;
        if Instant::now() >= expires_at {
            report.stage = DeliveryStage::Resolution;
            report.category = DeliveryCategory::SourceExpired;
            return Err(report);
        }
        let offer = PreparedAudioOffer {
            logical: logical_descriptor_object_at(
                &url,
                self.transport.metadata_fixture_origin.as_ref(),
            ),
            url,
            bitrate,
            variant: selected_variant(bitrate, gain),
            session,
            report,
            expires_at,
        };
        offer.validate(service, token, cancellation)?;
        Ok(offer)
    }

    /// Resolve only a cache miss/revalidation. The accepted offer is consumed
    /// exactly once; it does not repeat the authenticated offer-list request.
    pub(crate) fn resolve_offer(
        &self,
        service: &MusicService,
        token: &AccessToken,
        offer: PreparedAudioOffer,
        cancellation: &DeliveryCancellation,
    ) -> Result<RemotePlaybackSource, DeliveryReport> {
        offer.validate(service, token, cancellation)?;
        let PreparedAudioOffer {
            url,
            bitrate,
            logical,
            variant,
            session,
            report,
            expires_at,
        } = offer;
        let (descriptor, mut report) =
            self.transport
                .descriptor_body(report, url, token, cancellation)?;
        report.stage = DeliveryStage::Resolution;
        let parts = xml::parse(&descriptor).map_err(|category| {
            report.category = match category {
                xml::MetadataCategory::ProtectionRequired => {
                    report.protection_required = true;
                    DeliveryCategory::ProtectionRequired
                }
                xml::MetadataCategory::PreviewOnly => DeliveryCategory::PreviewOnly,
                xml::MetadataCategory::UnsupportedResponse => DeliveryCategory::UnsupportedResponse,
                xml::MetadataCategory::LegacySignatureRequired => {
                    DeliveryCategory::UnsupportedResponse
                }
            };
            report
        })?;
        if cancellation.cancelled(token) {
            report.category = DeliveryCategory::Cancelled;
            return Err(report);
        }
        if service.validate_binding(token, &session).is_err() {
            report.category = DeliveryCategory::SessionRequired;
            return Err(report);
        }
        if Instant::now() >= expires_at {
            report.category = DeliveryCategory::SourceExpired;
            return Err(report);
        }
        let uri = legacy_uri(&parts).map_err(|category| DeliveryReport { category, ..report })?;
        let identity = HttpResourceIdentity::from_selected_descriptor(
            &parts, bitrate, &uri, logical, variant, 2,
        );
        if let Some(origin) = &self.media_fixture_origin {
            let parsed = Url::parse(&uri).map_err(|_| DeliveryReport {
                category: DeliveryCategory::UnsafeResource,
                ..report
            })?;
            let resource = Zeroizing::new(format!(
                "{}{}",
                origin.as_str().trim_end_matches('/'),
                parsed.path()
            ));
            return RemotePlaybackSource::from_loopback_composition(&resource, expires_at)
                .map(|source| source.with_http_cache_resource(identity))
                .map_err(|_| DeliveryReport {
                    category: DeliveryCategory::SourceExpired,
                    ..report
                });
        }
        RemotePlaybackSource::from_resolver(&uri, expires_at)
            .map(|source| source.with_http_cache_resource(identity))
            .map_err(|_| DeliveryReport {
                category: if Instant::now() >= expires_at {
                    DeliveryCategory::SourceExpired
                } else {
                    DeliveryCategory::UnsafeResource
                },
                ..report
            })
    }

    #[cfg(test)]
    fn select_mp3(&self, options: Vec<DeliveryOption>) -> Result<Url, DeliveryCategory> {
        self.select_mp3_details(options).map(|(url, _, _)| url)
    }

    fn select_mp3_details(
        &self,
        options: Vec<DeliveryOption>,
    ) -> Result<(Url, u32, Option<bool>), DeliveryCategory> {
        // A declared transport changes the protocol contract. Do not silently
        // ignore protected/unknown declarations by selecting another entry.
        if options
            .iter()
            .any(|option| option.transport == DeliveryTransport::Protected)
        {
            return Err(DeliveryCategory::ProtectionRequired);
        }
        if options
            .iter()
            .any(|option| option.transport == DeliveryTransport::Unsupported)
        {
            return Err(DeliveryCategory::UnsupportedResponse);
        }
        let mp3 = options
            .iter()
            .filter(|option| option.codec == Codec::Mp3)
            .collect::<Vec<_>>();
        if mp3.is_empty() {
            return Err(DeliveryCategory::UnsupportedCodec);
        }
        // Conflicting protection declarations are never resolved by selecting
        // the less restrictive MP3 entry or interpreting an opaque key.
        if mp3.iter().any(|option| option.protected()) {
            return Err(DeliveryCategory::ProtectionRequired);
        }
        for (index, option) in mp3.iter().enumerate() {
            if option.download_info_url.is_some()
                && mp3.iter().skip(index + 1).any(|other| {
                    option.download_info_url == other.download_info_url
                        && (option.preview != other.preview
                            || (option.bitrate_in_kbps == other.bitrate_in_kbps
                                && option.gain != other.gain))
                })
            {
                return Err(DeliveryCategory::UnsupportedResponse);
            }
        }
        let mut selected = None;
        let mut failure = if mp3.iter().any(|option| option.preview.is_none()) {
            DeliveryCategory::PreviewUnverified
        } else {
            DeliveryCategory::PreviewOnly
        };
        for option in options {
            if option.codec != Codec::Mp3 || option.preview != Some(false) {
                continue;
            }
            let Some(resource) = option.download_info_url else {
                failure = DeliveryCategory::UnsupportedResponse;
                continue;
            };
            let url = match self
                .transport
                .validate_metadata_url(&Zeroizing::new(resource))
            {
                Ok(url) => url,
                Err(category) => {
                    failure = category;
                    continue;
                }
            };
            let bitrate = option.bitrate_in_kbps.unwrap_or(0);
            if selected.as_ref().is_none_or(|(selected_bitrate, _, _)| {
                bitrate_rank(self.quality, bitrate) > bitrate_rank(self.quality, *selected_bitrate)
            }) {
                selected = Some((bitrate, url, option.gain));
            }
        }
        selected
            .map(|(bitrate, url, gain)| (url, bitrate, gain))
            .ok_or(failure)
    }

    pub(crate) fn for_application_fixture(origin: &crate::application_fixture::Origin) -> Self {
        Self::loopback_composition(
            origin.url().as_str(),
            origin.url().as_str(),
            origin.url().as_str(),
        )
    }

    #[cfg(test)]
    pub(crate) fn for_test(api_origin: &str, metadata_origin: &str, media_origin: &str) -> Self {
        Self::loopback_composition(api_origin, metadata_origin, media_origin)
    }

    fn loopback_composition(api_origin: &str, metadata_origin: &str, media_origin: &str) -> Self {
        let fixture = |value: &str| {
            let url = Url::parse(value).expect("synthetic loopback origin");
            assert_eq!(url.scheme(), "http");
            assert_eq!(url.host_str(), Some("127.0.0.1"));
            assert!(url.port().is_some_and(|port| port != 0));
            assert!(url.username().is_empty() && url.password().is_none());
            assert!(url.query().is_none() && url.fragment().is_none());
            assert_eq!(url.path(), "/");
            url
        };
        Self {
            transport: DeliveryProbe {
                client: Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(2))
                    .redirect(Policy::none())
                    .retry(reqwest::retry::never())
                    .build()
                    .expect("synthetic descriptor client"),
                origin: fixture(api_origin),
                metadata_fixture_origin: Some(fixture(metadata_origin)),
            },
            media_fixture_origin: Some(fixture(media_origin)),
            quality: AudioQuality::default(),
        }
    }
}

fn bitrate_rank(quality: AudioQuality, bitrate: u32) -> (u8, u32) {
    if bitrate == 0 {
        // Missing optional metadata remains playable as a last resort.
        return (0, 0);
    }
    let ceiling = match quality {
        AudioQuality::Economy => 128,
        AudioQuality::Standard => 192,
        AudioQuality::High => u32::MAX,
    };
    if bitrate <= ceiling {
        (2, bitrate)
    } else {
        // If every known offer exceeds the preference, choose the smallest.
        (1, u32::MAX - bitrate)
    }
}

fn legacy_uri(parts: &xml::LegacyParts) -> Result<Zeroizing<String>, DeliveryCategory> {
    let host = Zeroizing::new(parts.host.to_ascii_lowercase());
    if !permitted_media_host(&host) {
        return Err(DeliveryCategory::MediaOriginUnverified);
    }
    // Preserve the exact opaque path for the checksum while rejecting URI
    // delimiters, encoded traversal and control characters before construction.
    if !parts.path.is_ascii()
        || !parts.path.starts_with('/')
        || parts.path.starts_with("//")
        || parts
            .path
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || b"/._-+=~".contains(&byte)))
        || parts.path.split('/').any(|part| matches!(part, "." | ".."))
        || !parts.server_input.is_ascii()
        || parts
            .server_input
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(DeliveryCategory::UnsafeResource);
    }
    let mut checksum = Checksum::new(ChecksumType::Md5).ok_or(DeliveryCategory::Configuration)?;
    checksum.update(LEGACY_CHECKSUM_PREFIX);
    checksum.update(&parts.path.as_bytes()[1..]);
    checksum.update(parts.server_input.as_bytes());
    let checksum = Zeroizing::new(checksum.string().ok_or(DeliveryCategory::Configuration)?);
    let uri = Zeroizing::new(format!(
        "https://{}/get-mp3/{}/{}{}",
        host.as_str(),
        checksum.as_str(),
        parts.timestamp.as_str(),
        parts.path.as_str()
    ));
    if uri.len() > MAX_RESOURCE_URL {
        return Err(DeliveryCategory::UnsafeResource);
    }
    Ok(uri)
}

#[cfg(test)]
mod tests;
