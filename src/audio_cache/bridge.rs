// SPDX-License-Identifier: GPL-3.0-or-later
//! Worker-side online playback selection and a separately admitted cache fill.
//!
//! Current Music account/offer admission precedes every selection. Fresh local
//! representations avoid XML/CDN resolution; stale/no-cache data still follows
//! strict HTTP validation. A resolved stream alone cannot admit storage writes.

use super::diagnostic::{self, Cause, Event};
use super::{
    AudioCache, CacheError, Cancellation, Lease, NetworkFence, NetworkGuard, OnlineCheck, Request,
    ResourceKey,
};
use crate::{
    music::MusicService,
    playback::{PlaybackSource, RemotePlaybackSource},
    session::AccessToken,
    stream::{DeliveryCancellation, DeliveryCategory, DeliveryReport, StreamResolver},
};

use super::http_policy::Reason;
use super::selection::Revalidation;
use std::{
    io::{self, Read},
    sync::{Arc, OnceLock},
};

pub(crate) struct Selection {
    pub source: PlaybackSource,
    pub fill: Option<Fill>,
}

#[derive(Clone, Copy)]
pub(crate) enum OnlineCachePolicy {
    Reuse { fill: bool },
    NetworkOnly,
    StoreUnavailable,
}

/// Admit the current Music offer before considering a local hit, resolving its
/// temporary CDN source only on a miss or when HTTP revalidation is required.
/// Call on the existing bounded resolution worker, never on GTK.
#[cfg(test)]
pub(crate) fn resolve(
    resolver: StreamResolver,
    service: &MusicService,
    token: &AccessToken,
    track: &str,
    cancellation: &DeliveryCancellation,
    binding: Option<(AudioCache, Lease)>,
) -> Result<Selection, DeliveryReport> {
    resolve_with_policy(
        resolver,
        service,
        token,
        track,
        cancellation,
        binding,
        OnlineCachePolicy::Reuse { fill: true },
    )
}

pub(crate) fn resolve_with_policy(
    resolver: StreamResolver,
    service: &MusicService,
    token: &AccessToken,
    track: &str,
    cancellation: &DeliveryCancellation,
    binding: Option<(AudioCache, Lease)>,
    policy: OnlineCachePolicy,
) -> Result<Selection, DeliveryReport> {
    if matches!(policy, OnlineCachePolicy::StoreUnavailable) {
        return Err(unavailable_cache());
    }
    let reuse = matches!(policy, OnlineCachePolicy::Reuse { .. });
    let allow_fill = matches!(policy, OnlineCachePolicy::Reuse { fill: true });
    // A positively different account must not retire that account's admission.
    // An expired/cleared session must retire the caller's still-current lease,
    // however, rather than leaving its previous successful admission usable.
    let (binding, authenticated) = match service.cache_scope(token) {
        Ok(scope) => (
            binding.filter(|(_, lease)| lease.matches_scope(&scope)),
            true,
        ),
        Err(_) => (binding, false),
    };
    let fence = binding
        .as_ref()
        .filter(|(cache, _)| authenticated && cache.0.authority.private_http())
        .and_then(|(cache, lease)| {
            ResourceKey::track(track)
                .ok()
                .map(|key| NetworkFence::new(cache.clone(), lease, key))
        })
        .transpose()
        .map_err(|_| unavailable_cache())?;
    let mut network = begin_network(fence.as_ref())?;
    // Permission/integrity work overlaps the lightweight authenticated offer.
    let (check, refusal) = start_check(&binding, track, reuse);
    #[cfg(test)]
    let lookup_requested = check.is_some();
    // This projection can only retire the same still-current attempt. It
    // cannot authorize/commit a replay of the one-use online ticket.
    let lookup = check.and_then(|check| {
        let (cache, lease) = binding.as_ref()?;
        cache.lookup(lease.clone(), check)
    });
    #[cfg(test)]
    if reuse && binding.is_some() && lookup.is_none() {
        diagnostic::selection(
            if lookup_requested {
                "lookup-unavailable"
            } else {
                "lookup-check-unavailable"
            },
            None,
            None,
        );
    }
    let refused = |report: &DeliveryReport, network: Option<&NetworkGuard>| {
        if confirms_refusal(report)
            && let Some(network) = network
        {
            network.deny();
        }
        if authenticated
            && confirms_refusal(report)
            && let (Some((cache, lease)), Some((identity, sequence))) = (&binding, refusal)
        {
            let _ = cache.retire_http_refusal(lease, identity, sequence);
        }
        let reason = match report.http_status {
            Some(401 | 403) => Cause::Policy(super::http_policy::Reason::AccessDenied),
            Some(451) => Cause::Policy(super::http_policy::Reason::ContentRestricted),
            _ if cancellation.cancelled(token) => {
                Cause::Policy(super::http_policy::Reason::Cancelled)
            }
            _ if report.category == crate::stream::DeliveryCategory::MediaOriginUnverified => {
                Cause::SourceOriginUnverified
            }
            _ => Cause::AccessUnavailable,
        };
        diagnostic::report(Event::NotCacheable, reason);
    };
    let offer = resolver
        .prepare_offer(service, token, track, cancellation)
        .inspect_err(|report| refused(report, network.as_ref()))?;
    let mut prepared =
        lookup.and_then(|lookup| lookup.wait(|| offer.is_current(service, token, cancellation)));
    let mut freshness_expired = false;
    if authenticated
        && offer.cache_identity().is_none()
        && prepared
            .as_ref()
            .is_some_and(|candidate| candidate.has_file())
    {
        diagnostic::report(
            Event::Checking,
            Cause::Policy(Reason::ApplicationUnverified),
        );
    }
    if authenticated
        && let (Some(identity), Some(candidate)) = (offer.cache_identity(), prepared.as_mut())
        && candidate.has_file()
    {
        match candidate.reuse_fresh(identity, offer.expires_at()) {
            Ok(kind) => {
                diagnostic::report(
                    Event::Checking,
                    match kind {
                        super::http_policy::Freshness::Explicit => Cause::FreshResponse,
                        super::http_policy::Freshness::Heuristic => Cause::HeuristicFreshResponse,
                    },
                );
                // The hit's own memory-only deadline also fences delayed
                // GTK/player admission without resolving a URL speculatively.
                let hit = prepared.take().and_then(|candidate| {
                    candidate
                        .admit(|| offer.is_current(service, token, cancellation))
                        .ok()
                        .flatten()
                });
                if hit.is_some() {
                    drop(network.take());
                }
                if let Some(source) =
                    hit.and_then(|hit| PlaybackSource::cached_file_local(hit).ok())
                {
                    return Ok(Selection {
                        source: source.with_selected_mp3_bitrate(offer.bitrate()),
                        fill: None,
                    });
                }
            }
            Err(Reason::ApplicationChanged) => {
                // This is a changed selection/quality, not an assertion that
                // every new physical CDN locator contains different bytes.
                diagnostic::report(Event::Stale, Cause::Policy(Reason::ApplicationChanged));
                if candidate.retire_record().is_err() {
                    diagnostic::report(Event::NotCacheable, Cause::Busy);
                }
                candidate.discard_file();
            }
            Err(reason) => {
                freshness_expired = reason == Reason::FreshnessExpired;
                diagnostic::report(Event::Checking, Cause::Policy(reason));
            }
        }
    }
    if network.is_none() {
        network = begin_network(fence.as_ref())?;
    }
    let remote = resolver
        .resolve_offer(service, token, offer, cancellation)
        .inspect_err(|report| refused(report, network.as_ref()))?
        .with_cache_fence(fence);
    let online = || Selection {
        source: PlaybackSource::remote(remote.clone()),
        fill: None,
    };
    let Some((cache, lease)) = binding.filter(|_| authenticated) else {
        #[cfg(test)]
        diagnostic::selection(
            if authenticated {
                "binding-unavailable"
            } else {
                "account-unverified"
            },
            None,
            None,
        );
        return Ok(online());
    };
    let Some(mut prepared) = prepared else {
        if !allow_fill {
            return Ok(online());
        }
        // Speculative disk work is optional. A freshly authenticated source
        // still admits a bounded private HTTP write through memory-only state.
        let admitted = ResourceKey::track(track).ok().is_some_and(|key| {
            let admission = cache.admit_source_for_write(&lease, key, || {
                !cancellation.cancelled(token) && !remote.is_expired()
            });
            #[cfg(test)]
            if let Err(error) = admission {
                diagnostic::selection("speculative-admission-error", Some(error), None);
            }
            admission.is_ok()
        });
        return Ok(if admitted {
            diagnostic::report(Event::Miss, Cause::Empty);
            fill_selection(
                cache,
                lease,
                token,
                cancellation,
                remote,
                track,
                resolver,
                service.clone(),
                FillMode::Speculative,
            )
        } else {
            online()
        });
    };
    let mut preserve_record = false;
    let mut fill_mode = FillMode::Ordinary;
    if prepared.has_file() {
        let initial_refresh = prepared.needs_initial_refresh();
        match prepared.revalidate_http(&resolver, &remote, token, cancellation) {
            Ok(Revalidation::Same) => {}
            Ok(Revalidation::Different(reason)) => {
                // Only positive current representation/version evidence may
                // replace an otherwise intact retained MP3.
                diagnostic::report(Event::Stale, Cause::Policy(reason));
                if prepared.retire_record().is_err() {
                    diagnostic::report(Event::NotCacheable, Cause::Busy);
                }
                prepared.discard_file();
            }
            Ok(Revalidation::RefreshFresh(reason)) if freshness_expired && !initial_refresh => {
                // A new replica's tag does not validate the old bytes. Its
                // actual fresh response can instead seed one new complete
                // copy, retaining the old record until successful publication.
                fill_mode = FillMode::FreshnessRefresh;
                diagnostic::report(Event::Stale, Cause::Policy(reason));
                diagnostic::report(Event::Checking, Cause::ExpiredResponseRefresh);
                prepared.discard_file();
            }
            Ok(Revalidation::Unproven(reason) | Revalidation::RefreshFresh(reason)) => {
                // Independent replica tags, missing proof and legacy binding
                // uncertainty are not evidence of changed or corrupt bytes.
                preserve_record = !initial_refresh;
                diagnostic::report(Event::Stale, Cause::Policy(reason));
                diagnostic::report(
                    Event::Stale,
                    if initial_refresh {
                        Cause::LegacyRefresh
                    } else {
                        Cause::RecordRetained
                    },
                );
                prepared.discard_file();
            }
            Err(reason) => {
                let refusal = matches!(
                    reason,
                    Reason::NoStore | Reason::ContentRestricted | Reason::AccessDenied
                );
                if let Some(network) = &network {
                    match reason {
                        Reason::NoStore => network.prohibit_reuse(),
                        Reason::ContentRestricted | Reason::AccessDenied => network.deny(),
                        _ => {}
                    }
                }
                let corrupt = reason == Reason::Integrity;
                preserve_record = !corrupt;
                diagnostic::report(Event::Stale, Cause::Policy(reason));
                if (refusal || corrupt) && prepared.retire_record().is_err() {
                    diagnostic::report(Event::NotCacheable, Cause::Busy);
                }
                prepared.discard_file();
                if !refusal && !corrupt {
                    diagnostic::report(Event::Stale, Cause::RecordRetained);
                }
            }
        }
    } else {
        diagnostic::report(Event::Miss, Cause::Empty);
    }
    drop(network);
    match prepared.admit(|| !cancellation.cancelled(token) && !remote.is_expired()) {
        Ok(Some(hit)) => Ok(Selection {
            source: PlaybackSource::cached_file(hit, remote.clone())
                .unwrap_or_else(|_| PlaybackSource::remote(remote)),
            fill: None,
        }),
        Ok(None) if preserve_record || !allow_fill => Ok(online()),
        Ok(None) => Ok(fill_selection(
            cache,
            lease,
            token,
            cancellation,
            remote,
            track,
            resolver,
            service.clone(),
            fill_mode,
        )),
        Err(error) => {
            #[cfg(test)]
            diagnostic::selection("prepared-admission-error", Some(error), None);
            #[cfg(not(test))]
            let _ = error;
            Ok(online())
        }
    }
}

fn unavailable_cache() -> DeliveryReport {
    DeliveryReport::new(DeliveryCategory::Configuration, None)
}

fn begin_network(fence: Option<&NetworkFence>) -> Result<Option<NetworkGuard>, DeliveryReport> {
    fence
        .map(NetworkFence::begin)
        .transpose()
        .map(Option::flatten)
        .map_err(|_| unavailable_cache())
}

fn confirms_refusal(report: &DeliveryReport) -> bool {
    matches!(report.http_status, Some(401 | 403 | 451))
        || matches!(report.metadata_http_status, Some(401 | 403 | 451))
        || matches!(
            report.category,
            DeliveryCategory::AccessDenied
                | DeliveryCategory::Forbidden
                | DeliveryCategory::MissingScopes
                | DeliveryCategory::Restricted
                | DeliveryCategory::ProtectionRequired
                | DeliveryCategory::PreviewOnly
        )
}

fn start_check(
    binding: &Option<(AudioCache, Lease)>,
    track: &str,
    reuse: bool,
) -> (Option<OnlineCheck>, Option<(super::ResourceIdentity, u64)>) {
    let Some((cache, lease)) = binding.as_ref() else {
        return (None, None);
    };
    let Ok(key) = ResourceKey::track(track) else {
        return (None, None);
    };
    if reuse {
        let check = cache.begin_online_check(lease, key).ok();
        let refusal = check.as_ref().map(|check| (check.identity, check.sequence));
        (check, refusal)
    } else {
        (None, cache.begin_online_refusal_check(lease, key).ok())
    }
}

/// A separate user request to save a track must never own a playable hit.
/// Resolve the same full authenticated offer before registering its write.
pub(crate) fn resolve_explicit_fill(
    resolver: StreamResolver,
    service: &MusicService,
    token: &AccessToken,
    track: &str,
    cancellation: &DeliveryCancellation,
    (cache, lease): (AudioCache, Lease),
) -> Result<Option<Fill>, DeliveryReport> {
    let scope = service
        .cache_scope(token)
        .map_err(|_| DeliveryReport::new(DeliveryCategory::SessionRequired, None))?;
    if !lease.matches_scope(&scope) {
        return Err(DeliveryReport::new(DeliveryCategory::SessionRequired, None));
    }
    let key = ResourceKey::track(track)
        .map_err(|_| DeliveryReport::new(DeliveryCategory::InvalidTrack, None))?;
    let network = cache
        .begin_network(&lease, key)
        .map_err(|_| unavailable_cache())?;
    let remote = resolver
        .resolve(service, token, track, cancellation)
        .inspect_err(|error| {
            if confirms_refusal(error)
                && let Some(network) = &network
            {
                network.deny();
            }
        })?;
    drop(network);
    Ok(build_fill(
        cache,
        lease,
        token,
        cancellation,
        remote,
        track,
        resolver,
        service.clone(),
        FillMode::Explicit,
    ))
}

/// One independent full-response save for a selected track. Neither the
/// GStreamer source nor its EOS/seek/range lifecycle owns the cache transaction.
#[allow(clippy::too_many_arguments)]
fn fill_selection(
    cache: AudioCache,
    lease: Lease,
    token: &AccessToken,
    cancellation: &DeliveryCancellation,
    remote: RemotePlaybackSource,
    track: &str,
    resolver: StreamResolver,
    service: MusicService,
    mode: FillMode,
) -> Selection {
    let source = PlaybackSource::remote(remote.clone());
    let fill = build_fill(
        cache,
        lease,
        token,
        cancellation,
        remote,
        track,
        resolver,
        service,
        mode,
    );
    Selection { source, fill }
}

#[allow(clippy::too_many_arguments)]
fn build_fill(
    cache: AudioCache,
    lease: Lease,
    token: &AccessToken,
    cancellation: &DeliveryCancellation,
    remote: RemotePlaybackSource,
    track: &str,
    resolver: StreamResolver,
    service: MusicService,
    mode: FillMode,
) -> Option<Fill> {
    if cancellation.cancelled(token) || remote.is_expired() {
        return None;
    }
    let key = ResourceKey::track(track).ok()?;
    // Keep independently selected playback writes across ordinary Next. An
    // explicit save's separate playlist cancellation still fences its writes.
    let delivery = DeliveryCancellation::new();
    let active_delivery = delivery.clone();
    let active_token = token.clone();
    let active_service = service.clone();
    let active_lease = lease.clone();
    let playlist_cancellation = (mode == FillMode::Explicit).then(|| cancellation.clone());
    let current = move || {
        !active_delivery.cancelled(&active_token)
            && playlist_cancellation
                .as_ref()
                .is_none_or(|job| !job.cancelled(&active_token))
            && active_service
                .cache_scope(&active_token)
                .is_ok_and(|scope| active_lease.matches_scope(&scope))
    };
    let request = if mode == FillMode::Explicit {
        cache.begin_explicit_write(&lease, key, current).ok()?
    } else {
        let Ok(mut request) = cache.begin(&lease, key) else {
            diagnostic::report(Event::NotCacheable, Cause::Busy);
            return None;
        };
        if cache.retain_write(&mut request, current).is_err() {
            diagnostic::report(Event::NotCacheable, Cause::AdmissionRevoked);
            return None;
        }
        request
    };
    let control = FillControl {
        cancellation: request.cancellation(),
        delivery: delivery.clone(),
        reason: Arc::new(OnceLock::new()),
    };
    Some(Fill {
        cache,
        request,
        token: token.clone(),
        cancellation: delivery,
        resolver,
        service,
        remote,
        track: track.to_owned(),
        mode,
        control,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FillMode {
    Ordinary,
    Speculative,
    Explicit,
    FreshnessRefresh,
}

pub(crate) struct Fill {
    cache: AudioCache,
    request: Request,
    token: AccessToken,
    cancellation: DeliveryCancellation,
    resolver: StreamResolver,
    service: MusicService,
    remote: RemotePlaybackSource,
    track: String,
    mode: FillMode,
    control: FillControl,
}
#[derive(Clone)]
pub(crate) struct FillControl {
    cancellation: Cancellation,
    delivery: DeliveryCancellation,
    reason: Arc<OnceLock<Cause>>,
}
impl FillControl {
    #[cfg(test)]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }
    pub(crate) fn cancel(&self, reason: Cause) {
        let _ = self.reason.set(reason);
        self.cancellation.cancel();
        self.delivery.cancel();
    }
}
impl Fill {
    pub(crate) fn with_track(mut self, track: &crate::music::Track) -> Self {
        if track.id == self.track {
            self.request.track = Some(track.clone());
        }
        self
    }

    pub(crate) fn control(&self) -> FillControl {
        self.control.clone()
    }
    #[cfg(test)]
    pub(crate) fn cancellation(&self) -> Cancellation {
        self.request.cancellation()
    }

    pub(crate) fn run(self) -> Result<(), CacheError> {
        if self.retain_existing_record()? {
            diagnostic::report(Event::Stale, Cause::RecordRetained);
            return Ok(());
        }
        let network = self
            .cache
            .begin_network(&self.request.lease, self.request.permit.identity.track)?;
        let mut rejection = None;
        let mut earlier_refusal = None;
        let result = self.download(&mut rejection, &mut earlier_refusal);
        if !matches!(&result, Ok(true))
            && let Some(reason) = rejection
                .filter(|reason| {
                    matches!(
                        reason,
                        Reason::NoStore | Reason::AccessDenied | Reason::ContentRestricted
                    )
                })
                .or(earlier_refusal)
        {
            if let Some(network) = network.as_ref() {
                if reason == Reason::NoStore {
                    network.prohibit_reuse();
                } else {
                    network.deny();
                }
            }
            self.retire_refused_record();
            rejection = Some(reason);
        }
        match &result {
            Ok(true) => diagnostic::report(Event::WriteConfirmed, Cause::Complete),
            Ok(false) => diagnostic::report(Event::Stale, Cause::RecordRetained),
            Err(error) => {
                let phase = self.request.write.as_ref().map_or(0, |write| {
                    write.phase.load(std::sync::atomic::Ordering::Acquire)
                });
                let cause = self
                    .control
                    .reason
                    .get()
                    .copied()
                    .or_else(|| {
                        rejection
                            .filter(|reason| {
                                matches!(
                                    reason,
                                    Reason::NoStore
                                        | Reason::AccessDenied
                                        | Reason::ContentRestricted
                                )
                            })
                            .map(Cause::Policy)
                    })
                    .or_else(|| self.cache.retired_lease_cause(&self.request.lease))
                    .or_else(|| {
                        self.token
                            .is_expired()
                            .then_some(Cause::PlaybackAccessExpired)
                    })
                    .or_else(|| rejection.map(Cause::Policy))
                    .unwrap_or(match error {
                        CacheError::Revoked | CacheError::NoGrant | CacheError::Expired => {
                            Cause::AdmissionRevoked
                        }
                        CacheError::Cancelled if phase > 0 => Cause::FinalizationCancelled,
                        CacheError::Cancelled => Cause::Policy(Reason::Cancelled),
                        CacheError::Limit => Cause::Limit,
                        CacheError::Busy | CacheError::Duplicate => Cause::Busy,
                        _ if phase >= 2 => Cause::AtomicCommitFailed,
                        _ => Cause::WriteFailed,
                    });
                diagnostic::report(Event::NotCacheable, cause);
            }
        }
        result.map(|_| ())
    }

    /// A speculative lookup miss is not proof that the disk record is absent.
    /// Verify the candidate on this worker before issuing any media GET; modern
    /// complete records are retained until selection can revalidate them.
    fn retain_existing_record(&self) -> Result<bool, CacheError> {
        if self.mode == FillMode::Explicit && self.cache.0.authority.private_http() {
            // A whole-file download may have become eligible in a concurrent
            // fill. Retain it only if it can meet this request's offline goal.
            return self
                .cache
                .offline_availability(&self.request.lease, self.request.permit.identity.track);
        }
        if !matches!(self.mode, FillMode::Speculative | FillMode::Explicit) {
            return Ok(false);
        }
        let current = || {
            self.cache.lease_current(&self.request.lease)?;
            if self.request.cancellation().is_cancelled()
                || self.cancellation.cancelled(&self.token)
            {
                return Err(CacheError::Cancelled);
            }
            let scope = self
                .service
                .cache_scope(&self.token)
                .map_err(|_| CacheError::Cancelled)?;
            if !self.request.lease.matches_scope(&scope) {
                return Err(CacheError::Cancelled);
            }
            Ok(())
        };
        current()?;
        let identity = self.request.permit.identity;
        let path = self.cache.path(identity.key());
        // Non-mutating and outside the I/O/state gate: a slow integrity read
        // cannot block GTK or remove a record concurrently replaced by Clear.
        let complete = match super::inspect_record(
            &path,
            identity.key(),
            Some(identity.scope()),
            self.request.permit.content,
        ) {
            Ok(file) => file.is_some(),
            Err(CacheError::InvalidInput) => false,
            Err(error) => return Err(error),
        };
        let metadata = if complete {
            match super::read_http_record(&path) {
                Ok(metadata) => metadata,
                Err(CacheError::InvalidInput | CacheError::Limit) => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        current()?;
        // Modern complete records do not trigger duplicate whole downloads.
        // Legacy records lack a measured reuse lease/selection schema: one
        // normal authorized full response can replace them after completion,
        // without pretending that an old file was proved byte-equivalent.
        Ok(metadata.is_some_and(|metadata| !metadata.needs_initial_refresh()))
    }

    fn download(
        &self,
        rejection: &mut Option<Reason>,
        earlier_refusal: &mut Option<Reason>,
    ) -> Result<bool, CacheError> {
        self.cache.start_write(&self.request)?;
        diagnostic::report(Event::Downloading, Cause::FullResponse);
        let (response, policy, remote) = match self.fetch(earlier_refusal) {
            Ok(fetched) => fetched,
            Err(reason) => {
                *rejection = Some(reason);
                return Err(CacheError::HttpPolicyRequired);
            }
        };
        if self.mode == FillMode::FreshnessRefresh && !policy.fresh_reusable() {
            // Metadata on a previous HEAD never overrides the actual complete
            // response. Drop its unread body and keep the original record.
            return Ok(false);
        }
        let private_http = self.cache.0.authority.private_http();
        if private_http && !policy.reusable() {
            *rejection = Some(Reason::ValidatorsMissing);
            return Err(CacheError::HttpPolicyRequired);
        }
        let expected = policy.complete_mp3().map_err(|reason| {
            *rejection = Some(reason);
            CacheError::HttpPolicyRequired
        })?;
        self.cache.check_request(&self.request)?;
        let failure = std::cell::Cell::new(None);
        let reader = WholeResponse {
            response,
            expected,
            received: 0,
            failure: &failure,
        };
        let result = if private_http {
            self.cache
                .put_reader_http_attempt(&self.request, reader, |sha, bytes| {
                    policy.record_source(&remote, sha, bytes).map_err(|reason| {
                        *rejection = Some(reason);
                        CacheError::HttpPolicyRequired
                    })
                })
        } else {
            self.cache.put_reader_attempt(&self.request, reader)
        };
        if result.is_err() && rejection.is_none() {
            *rejection = failure.get();
        }
        result.map(|_| true)
    }

    /// An explicit refusal from the actual complete-response request must not
    /// leave an old record eligible. Fence writes before worker-only deletion;
    /// failed cleanup fences cache admission instead of silently retaining it.
    fn retire_refused_record(&self) {
        let identity = self.request.permit.identity;
        let _ = self.cache.retire_http_refusal(
            &self.request.lease,
            identity,
            self.request.permit.revision,
        );
        if !self.cache.revoke_resource_writes(
            &self.request.lease,
            identity,
            self.request.permit.revision,
        ) {
            return;
        }
        let retired = (|| {
            self.cache.lease_current(&self.request.lease)?;
            let _io = self.cache.io()?;
            if !self.cache.revoke_resource_writes(
                &self.request.lease,
                identity,
                self.request.permit.revision,
            ) {
                return Ok(());
            }
            super::remove_record(&self.cache.path(identity.key()))
        })();
        if retired.is_err() {
            // The request only started after its per-resource durable
            // suspension. A cleanup error must not clear unrelated entries.
            diagnostic::report(Event::NotCacheable, Cause::WriteFailed);
        }
    }

    fn fetch(
        &self,
        earlier_refusal: &mut Option<Reason>,
    ) -> Result<
        (
            reqwest::blocking::Response,
            super::http_policy::ResponsePolicy,
            RemotePlaybackSource,
        ),
        Reason,
    > {
        self.current()?;
        let mut remote = self.remote.clone();
        let mut refreshed = false;
        if remote.is_expired() {
            remote = self.refresh()?;
            refreshed = true;
        }
        loop {
            self.current()?;
            match self
                .resolver
                .download_response(&remote, &self.token, &self.cancellation)
            {
                Ok((response, policy)) => {
                    self.current()?;
                    return Ok((response, policy, remote));
                }
                Err(error) if !refreshed && matches!(error.status, Some(403 | 410)) => {
                    if error.status == Some(403) {
                        *earlier_refusal = Some(Reason::AccessDenied);
                    }
                    let renewed = self.refresh()?;
                    if renewed.http_cache_uri_hash() == remote.http_cache_uri_hash() {
                        return Err(error.reason);
                    }
                    remote = renewed;
                    refreshed = true;
                }
                Err(error) => return Err(error.reason),
            }
        }
    }
    fn refresh(&self) -> Result<RemotePlaybackSource, Reason> {
        self.current()?;
        let remote = self
            .resolver
            .resolve(&self.service, &self.token, &self.track, &self.cancellation)
            .map_err(delivery_reason)?;
        self.current()?;
        Ok(remote)
    }
    fn current(&self) -> Result<(), Reason> {
        if self.cancellation.cancelled(&self.token)
            || self.cache.check_request(&self.request).is_err()
        {
            return Err(Reason::Cancelled);
        }
        let scope = self
            .service
            .cache_scope(&self.token)
            .map_err(|_| Reason::Cancelled)?;
        if !self.request.lease.matches_scope(&scope) {
            return Err(Reason::Cancelled);
        }
        Ok(())
    }
}
fn delivery_reason(report: DeliveryReport) -> Reason {
    if report.http_status == Some(451)
        || report.metadata_http_status == Some(451)
        || report.category == DeliveryCategory::Restricted
    {
        return Reason::ContentRestricted;
    }
    if confirms_refusal(&report) {
        return Reason::AccessDenied;
    }
    match report.category {
        DeliveryCategory::Cancelled | DeliveryCategory::SessionRequired => Reason::Cancelled,
        DeliveryCategory::Timeout => Reason::Timeout,
        DeliveryCategory::SourceExpired => Reason::SourceExpired,
        DeliveryCategory::Network => Reason::Network,
        _ => Reason::UnsupportedStatus,
    }
}
struct WholeResponse<'a> {
    response: reqwest::blocking::Response,
    expected: u64,
    received: u64,
    failure: &'a std::cell::Cell<Option<Reason>>,
}
impl Read for WholeResponse<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let count = self.response.read(out).inspect_err(|error| {
            self.failure.set(Some(
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) {
                    Reason::Timeout
                } else {
                    Reason::Network
                },
            ));
        })?;
        let Some(received) = self
            .received
            .checked_add(count as u64)
            .filter(|n| *n <= self.expected)
        else {
            self.failure.set(Some(Reason::InvalidLength));
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        };
        self.received = received;
        if count == 0 && received != self.expected {
            self.failure.set(Some(Reason::InvalidLength));
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
