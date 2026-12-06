<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Architecture

Karin uses Rust, GTK4 and Libadwaita for a native Linux interface and GStreamer
for playback. Keeping one typed service, one queue and one audio engine lets
the interface, system controls and integrations observe the same session.
WebKitGTK6 serves the browser-session sign-in.

```mermaid
flowchart TD
    UI[GTK coordinator] --> KORE[KORE Rust crate]
    KORE --> Service[MusicService]
    KORE --> Queue[MusicQueue]
    UI --> Source[StreamResolver and cache adapters]
    Source --> KORE
    Source --> Playback[PlaybackController]
    Playback --> GStreamer[GStreamer worker]
    Playback --> KORE
    MPRIS[MPRIS] <--> UI
    UI --> Discord[Discord IPC]
```

## Ownership and execution

| Area | Modules | Responsibility |
| --- | --- | --- |
| Sign-in | `ui::music::login`, `ui::auth`, `auth`, `oauth`, `independent_auth` | Dialog lifecycle, credential admission and provider-specific flows |
| Private state | `credentials`, `session_lifecycle`, `settings` | Protected storage, preferences and forgetting |
| Playback effects | `ui::music::player`, `ui::music::playback_restore`, `playback_session`, `stream`, `playback` | Apply decisions, persist continuation, admit sources and run one player |
| Cache adapters | `cache_budget`, `catalog_cache`, `artwork`, `audio_cache` | Disk inventory, account-scoped stores and file operations |
| Desktop | `ui`, `mpris`, `discord_presence`, `updates` | Presentation, tray, media controls, presence and release checks |

Widgets send typed intents. HTTP, parsing and file I/O run on bounded workers
and return results to the GTK main context. Each ordinary read lane holds one
running request and one latest pending request. Writes and Wave feedback have
separate serialized lanes. Account, request, source and intent generations
fence results from retired state. Weak view ownership and deferred membership
reads prevent late and reentrant GTK updates.

The audio worker owns GStreamer. Shutdown bypasses the command queue and
transitions to Null without blocking GTK on a join. Application holds let
admitted durable operations settle before conflicting I/O begins. Native
plugin calls can delay cooperative shutdown.

## KORE workspace crate

The Linux client depends on [`kore`](../crates/kore/Cargo.toml). The shared crate
can build and run its tests without GTK, Libadwaita, WebKitGTK or GStreamer.
Native and Flatpak use the same Rust implementations through their ordinary
application paths. The GTK coordinator owns one Music service and one queue.
The GStreamer worker owns the playback pipeline and supplies confirmed state to
MPRIS through the desktop coordinator.

| Area | Shared implementation | Linux entry point and behavior checked by fixtures |
| --- | --- | --- |
| Auth and session | [`session`](../crates/kore/src/session.rs), [`music`](../crates/kore/src/music.rs) | [Request completion](../src/ui/music.rs) and [offline admission and reconnect](../src/ui/music/persistence/offline.rs) use account, token lifetime and generation checks. Tests cover local expiry, confirmed refusal and stale replies. The browser and secure credential backends remain in the desktop client. |
| Music API | [`music`](../crates/kore/src/music.rs), [`cover`](../crates/kore/src/cover.rs) | [Linux service construction](../src/music.rs) supplies the localized fallback. Loopback service tests cover validation, request handling, response normalization and errors. The Linux stream resolver retains media origin and protection checks. |
| Playback control | [`playback_intent`](../crates/kore/src/playback_intent.rs) | The [GTK player](../src/ui/music/player.rs), [continuation store](../src/playback_session.rs) and [GStreamer worker](../src/playback.rs) apply shared Play, Retry, Resume, Seek and Restore decisions. Tests cover occurrence, quality, position and native seek acknowledgements. |
| Queue and Wave | [`queue`](../crates/kore/src/queue.rs), [`music::wave`](../crates/kore/src/music/wave.rs) | The [player](../src/ui/music/player.rs) selects occurrences and the [radio coordinator](../src/ui/music/radio.rs) feeds events from the same player into Wave. Tests cover duplicates, order, repeat, shuffle, and a single start POST after an ambiguous reply. |
| Cache management | [`cache_policy`](../crates/kore/src/cache_policy/mod.rs) | [Budget enforcement](../src/cache_budget.rs), [offline reads](../src/audio_cache/offline.rs) and [refusal recovery](../src/audio_cache/suspension.rs) apply the shared quota, eligibility and fencing rules. The filesystem adapters retain durable writes and exact record identity. |
| Library and search | [`music` and its operation modules](../crates/kore/src/music.rs), [`music::library_index`](../crates/kore/src/music/library_index.rs) | [Search](../src/ui/music/search_view.rs) and [collection loading](../src/ui/music/continuous_loading.rs) use the shared service, normalized models and pagination. Tests cover ordered hydration, bounded page progress and stale requests. |
| Audio DSP | [`audio_dsp`](../crates/kore/src/audio_dsp.rs) | The [GStreamer tap](../src/playback/visualization.rs) submits decoded PCM and playback-clock timing. Tests cover frequency levels, Wave sector placement and retirement of stale measurements. |
| Adaptive visuals | [`visuals`](../crates/kore/src/visuals.rs) | The [artwork loader](../src/artwork.rs) uses the shared palette and the [Now Playing backdrop](../src/ui/music/now_playing/background.rs) uses shared interpolation and rasterization. Tests cover palette extraction, dither and visual transitions. GTK retains frame clocks and GSK rendering. |

## Sign-in and private state

The desktop login module owns the dialog, cancellation and Music account
validation. `KarinProvider` handles supported sign-in modes and delegates the
browser-session request and token exchange to the existing adapter. The
embedded browser uses an isolated WebKitGTK session with exact navigation and
callback checks. Library access and credential storage follow account validation.
[Provider attribution](LICENSING.md#upstream-components)

Independent sign-in uses a system browser, an exact registered IPv4 loopback
callback, Authorization Code and S256 PKCE. The opt-in terminal path validates
Yandex ID and Music against the same account. It stores credentials only on
explicit request, in a separate scope, and repeats validation on restore.
The earlier own-registration test passed Yandex ID and received HTTP 403 from
Music. The [earlier test](https://github.com/tracerxbrhd/karin/issues/5#issuecomment-6470853664)
records the result. [#35](https://github.com/tracerxbrhd/karin/issues/35) covers
the desktop login changes.

Native uses Secret Service. Flatpak stores an encrypted token envelope backed
by the Secret Portal. Both backends validate the saved account envelope,
including the token within it. Native confirms that Secret Service returns the
same bytes before completing a protected save. The D-Bus fixture covers legacy
text tokens and the binary account envelope ([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).
Unavailable storage permits memory-only login. Online restore requires fresh
Music validation. The offline admission rules below use a previously verified
account. Local token expiry and transport failure preserve eligible saved data.
A provider denial of the current bound session takes precedence even if its
local token expires while a request is running. The service and GTK check the
session binding before applying the outcome. Explicit logout and confirmed
session refusal take the existing durable cleanup path. Logout fences late work, drops the credential and purges retired
personal data. An uncertain cleanup keeps a visible Retry and prevents restore. Ordinary playback continuation stores bounded,
account-bound selectors, order and position. A normal exit also records whether
the current track was playing. After fresh account and track validation, Karin
resumes that occurrence from the saved position if it was playing. Paused
sessions and older snapshots remain paused. Wave sessions are transient.

## Catalog and queue

Search hydrates validated selectors in canonical batches of up to 50.
Navigation and membership reads have independent ownership. Ordinary views
stop at 2,000 positions or 100 pages. Opening Liked Tracks displays the first
page and continues through the collection index in batches of up to 50 tracks.
A search in an eligible playlist can use the same 20,000-position and 4 MiB
index. The UI mounts an overlapping bounded row window and sorts and filters
the available index. An anchor row keeps its screen position as scrolling
moves the mounted window. Downloads append from the verified local snapshot,
keeping existing rows and their cache indicators mounted. A new batch updates
the model and mounts its rows together. A short,
capped opacity stagger applies to newly visible rows without changing their
allocation, focus or interaction. Reduced Motion and High Contrast skip it
([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).
Click or keyboard activation of a playable catalog or queue row starts
its selected occurrence. Auxiliary row actions remain separately focusable.
The Liked Tracks heart uses the same verified reaction as playback controls.
Confirmed removals update the visible list and counts in place, retaining the
scroll anchor and the original source positions already in the playback queue.
Count and duration reflect the verified coverage. Cached metadata may
support labelled transport-error fallback. Current account or resource refusal
takes precedence over saved data.

Collection playback snapshots the bounded loaded source, including tracks
beyond position 500. Shuffle draws from the whole admitted source. Manual
queues and Wave use their existing bounds. Duplicate tracks retain their own
identity across filtering, sorting and queue edits. Catalog or server playlist
changes cannot rewrite an admitted playback context. The continuation record
stores up to 500 occurrences around the current position. MPRIS publishes
actual player state and addresses the current occurrence.

The queue grip moves its rendered track vertically inside the queue viewport.
Adjacent tracks make room as it crosses their slots. Releasing inside that
viewport moves the exact upcoming occurrence in the current queue.

Library writes serialize under the validated account. Each intent sends one
write and requires independent readback. Uncertain results reconcile through
GET. A confirmed unlike updates the loaded Liked Tracks view in place while
retaining its scroll anchor, filter, sort and existing playback queue. Playlist
edits use a complete revisioned snapshot and the exact server position of the
chosen occurrence. Compact playlist responses supply album selectors and
revisions for edit checks and readback. The editor attaches rich track metadata only after matching the playlist revision and ordered positions.
Revisions and ordered sequences are checked again before writing. Playlist
metadata edits and deletes can race with another client between independent
reads. Only confirmed Dislike for the current occurrence advances to the next
track.

## Playback and cache

StreamResolver admits supported, unprotected full MP3 offers over HTTPS under
exact origin and path checks. Descriptor/XML work is bounded. Music credentials
stay off CDN requests and signed media URLs stay in memory. PlaybackController
owns one GStreamer pipeline. An explicit Resume can renew an expired source
once for the same occurrence and then restore the confirmed position. MPRIS
publishes the selected occurrence's path. An offline transition can invalidate
pending work while retaining the path of the same selected occurrence. Native
playback state and seek acknowledgements come from the source bound to that
occurrence and its serial.

### KORE playback boundary

[Playback decisions](../crates/kore/src/playback_intent.rs) take exact queue
occurrences, normalized tracks and source facts. A playback plan carries the
selected occurrence, track ID, quality, position and autoplay intent. An
unavailable or missing selection cannot produce a plan.

| Path | Decision |
| --- | --- |
| Play | A queue row selects its exact position, including duplicates. A play action with a bare track reuses the first matching queue entry or appends it. A new play reads the current quality preference. |
| Retry | Reuses the captured quality for the same occurrence. Transport Play on a failed source uses its last confirmed position when available, then the continuation bound to that occurrence. Seek planning checks the admitted source's duration and seekability. |
| Restore | Projects the version 1 queue snapshot through admitted tracks. Only the original occurrence retains its saved position and can resume automatically. The position is bounded by the track duration when known. A replacement starts at zero and waits for Play. Older snapshots with no autoplay field restore paused. |

GTK supplies facts, checks account and request generations and applies the
decision to its one queue and one playback controller. The catalog provider
and stream resolver validate metadata and admit sources. The continuation
worker reads and writes the account-scoped version 1 format used by Karin
1.0.0. GStreamer owns pipeline state and seek completion, which MPRIS
publishes for the selected occurrence.

The audio quality preference in [issue #50](https://github.com/tracerxbrhd/karin/issues/50)
is captured on a new play request and kept on retry and source renewal for
that exact occurrence. Repeat One starts a new cycle of the occurrence and
reads the current setting. Playback settings list the three modes and their
bitrate descriptions. High chooses the
greatest available MP3 bitrate.
Standard and Economy prefer the greatest known bitrate up to 192 and 128 kbit/s
respectively, then the smallest higher known bitrate if needed. Unknown bitrate
remains playable as a last resort. The selected MP3 bitrate remains part of
cache admission even when playback falls back to another bitrate.

My Wave starts on request and uses the same player and feedback for every source.
Rotor receives a typed seed through `POST /rotor/session/new`.
The personal tuning dialog reads `GET /rotor/wave/settings` for the personal
seed. It offers supported enum choices with matching server-provided seeds.
The same start operation sends the selected seeds and admits the first batch
only when the response confirms the requested source and settings.
The Wave scenario directory combines activity contexts, the Rotor dashboard and
the station list. It keeps the provider's names and filters unknown, malformed or
duplicate selectors. Only this directory creates station sources. Album, artist
and playlist actions confirm an exact source with `GET /rotor/station/{seed}/info`
before starting; the session must echo the source before track lookup. The
station list has a dedicated 4 MiB response bound for the full catalog.
The liked source uses the authenticated account's kind-3 playlist as a single
seed. Rotor derives recommendations from that collection without needing a
local list of track IDs. Its bounded feedback queue uses actual listening
events. An ambiguous write stops continuation. Retry starts a new session for
the same source. Manual future-order editing is unavailable during Wave.

[Rotor session contract](https://ym.marshal.dev/yandex_music._client.rotor_sessions/) · [Station discovery and info](https://ym.marshal.dev/yandex_music._client.radio/) · [Yandex's Liked Tracks Wave](https://yandexmusic.userecho.ru/communities/45/topics/10818-filtr-trekov-v-plejliste-mne-nravitsya?page=1)

One default-on 2 GiB budget coordinates metadata, artwork and audio. Private
staging, atomic publication, integrity checks and shared LRU protect stored
data. Unlimited retains disk headroom and bounds on work. Clear, Disable,
logout and account changes fence pending admission. Automatic audio writes
default to Favorites and playlists in My Collection. Wave, search, other
catalog sources, and manually selected tracks each have an opt-in preference.
The Download all action in Favorites and in owned or liked playlists uses the
bounded catalog snapshot rather than the visible page (PR #63). It uses the
selected quality, shared quota and the same MP3 storage admission. The job
confirms membership of a foreign liked playlist again before requesting
audio. Completion reports the distinct records still in the cache and which
of those qualify for offline playback. A cache write failure can leave an
already admitted playback pipeline usable.

A track has three separate cache states. **Presence** describes complete,
integrity-checked local bytes. **Online reuse** compares the current Music
offer with the cached variant and uses compatible HTTP freshness or positive
revalidation. **Offline reuse** is a local decision from a previously verified
account, the exact recorded representation and the admission rules below. A
fresh online offer can avoid contacting the CDN on a cache hit. Offline
resolution opens the verified local file directly through the same GStreamer
player.

HTTP offline admission requires the saved full, unprotected MP3 response,
its authenticated application binding and a reliable recorded age. Fresh
responses use the private HTTP freshness calculation. While disconnected,
otherwise eligible stale responses can play up to 30 days of corrected age.
That limit is Karin's local policy. Responses requiring validation through
`no-cache` or stale `must-revalidate` stay unavailable offline. A `no-store`
response blocks reuse and triggers retirement of cached data. Before a
private HTTP request can deny access, the cache worker fences existing local
opens for the exact account and resource. Foreground resolution, Downloads
and the native remote pipeline hold this fence through their requests.
A validated account can start network playback during a pending protected
sign-in save or retry. The current account retains the network refusal
fence. The credential barrier continues to block cache reads and fills
and to withhold cold restore until the protected save is confirmed. If the
save changes the shared budget generation before GStreamer takes the source,
the refusal guard can use the current budget generation. The original owner,
account, audio-cache generation and lifetime still govern that handoff.
A newly verified publication can be used in the current process while a
remote pipeline is active. The response latch stops
new opens at confirmed denial or a native response prohibiting reuse.
A durable header attribute, or withdrawal
of the canonical policy sidecar on a filesystem without attributes, preserves
the boundary across crashes and rollback to 1.0.0. Publication under an
active suspension carries the same protection. A request waits for the
durable step before network I/O. If the step fails, the request can be retried
after storage recovers. A completed check without a refusal can remove
its own temporary marker or restore its withdrawn sidecar within quota.
A cache setting change invalidates old read and write leases. A worker can
still settle a clean fence for the same account lifetime and record, including
during normal shutdown. If caching is disabled, that settlement can return
only the existing record's withdrawn policy bytes under the current quota and
disk reserve. Clear, logout and account changes retire settlement ownership.
A confirmed response that prohibits storage keeps the fence even when a
setting change has already invalidated the request's write lease.
A confirmed refusal or interrupted process needs fresh revalidation or a
verified replacement. Independently licensed
exact bytes can use their own offline grant.

The private HTTP path uses the response policy and authenticated representation
saved by the existing cache format. A prior Yandex CDN response with a strong
ETag and Last-Modified can qualify even without an explicit freshness lifetime.
Protected streams and previews are excluded by the existing resolver. The
provider's official download feature remains a separate capability.
[RFC 9111, disconnected reuse](https://www.rfc-editor.org/rfc/rfc9111.html#section-4.2.4) ·
[Yandex Music help](https://yandex.ru/support/music/ru/listening-and-settings/app-settings)
A completed audio record can include bounded normalized Track metadata in an
optional header attribute, published atomically with the media and counted by
the same budget. Downloads in My Collection lists verified records for the
bound account and can recover names from saved collection pages when the audio
record has no description. Filters on that view project the same verified
account-scoped snapshot by offline eligibility. My Dislikes reads track
membership and metadata through the existing reaction library. Its Artists
tab reads the provider's bounded artist array for the validated account on
demand. Both lists keep their search local to the data already received.

A remembered credential in protected storage carries the account scope and
display name established during successful online account validation. A cold
start with confirmed disconnection opens account-scoped collection metadata,
cached artwork and the eligible occurrences of the saved queue. Offline cache
reads retry brief disk contention on their worker. A still-busy store leaves
the saved queue eligible for retry. The original position is restored for the
same occurrence. If that entry is unavailable, the next available local
selection stays paused. The temporary playable list can omit saved items.
Periodic writes and normal close keep the full saved order until an explicit
queue edit. When the original occurrence survives, its position and paused
state can still be saved. A lapsed online token can
still carry the previously verified local identity. Reconnect revalidates
the account before enabling online actions and preserves current local
playback. Confirmed access loss retires the saved session only for the
matching account and service generation. The offline transition stops new
catalog requests and retains that generation until revalidation. A provider
denial already received by an in-flight job still applies if local expiry or
the offline transition reached GTK first. An inconclusive reconnect keeps
the receipt binding while ordinary network operations remain suspended.
Transport loss and local expiry
preserve the verified local account. Logout explicitly retires the session.
Primary navigation stays available offline. Routes that need live catalog
access use an offline status page while My Collection exposes the saved
library. A six-second timer checks connectivity during offline sessions,
in addition to system network-change notifications. Only one account check
can run at a time. On reconnection the selected route returns to its normal
view, while a lapsed credential offers sign-in and keeps the local library.
See [PR #63](https://github.com/tracerxbrhd/karin/pull/63).
[HTTP caching](https://www.rfc-editor.org/rfc/rfc9111.html) · [Licensing](LICENSING.md)

## Presentation and desktop

Karin selects Russian or English from GLib's desktop language list at
startup, with Russian as the fallback. Translated actions and accessible
names keep their widget and action identities. Rust checks the arguments
of both variants of each formatted presentation message. The two exact
placeholder names from saved account records follow the current UI language.
Provider titles, lyrics and release note content keep their supplied language.


One pinned Info, Lyrics and Queue panel preserves intent across navigation and
resize. Lyrics follows the actual position of the current occurrence. Yandex
plain text requires an explicit rights indication. Synchronized lookup in
LRCLIB requires consent and sends public track metadata. Lyrics stay in memory.
Similar tracks and external lyrics load only for the relevant visible view.
The track pane shows the admitted MP3 bitrate below similar tracks for the
current occurrence, including on pause and on a verified cache hit. When
only decoder bitrate is available for a local file, the pane marks it as
approximate.
When a different track replaces visible details, the pane can keep one
noninteractive snapshot of the old viewport while the new cover loads. It
releases the snapshot on completion or after a short maximum wait. Selection
and request identity change immediately. Reduced Motion and High Contrast
apply the new details directly ([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).
System styling follows Libadwaita, with High Contrast and Reduced Motion.
Personalization lives in the same private preferences as the color scheme.
The left-hand settings navigation slides the current section's categories into
view. A category shortcut scrolls to its group and highlights it briefly. Reduced
Motion makes category disclosure and scrolling immediate
([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).
Appearance and layout choices are
visible as soon as their preferences page opens. Simplified previews show the
affected elements, and a visible selection mark follows the saved choice.
The custom accent palette uses a measured two-row grid so its controls stay
inside the Appearance group when it is revealed at narrow or wide widths.
The Integrations page owns the Discord toggle and connection status.
Navigation, its labels, panel side, footer density, and Now Playing layout
are independent. The workspace moves the existing navigation and search
widgets. Width constraints change only the effective layout. The controller,
queue, navigation history, and playback worker remain the same.

Adaptive accent and Now Playing share the decoded current cover. A bounded
in-memory palette cache keys results to the artwork loader's epoch, and the
owner admits only results for the current playback occurrence. Scoped CSS
changes the accent on music controls. Native dialogs and semantic colors keep
their Libadwaita treatment. Now Playing rasterizes album-derived gradients off
the GTK thread and dithers color before 8-bit quantization to reduce banding.
A cached GSK node keeps the texture across audio frames. While the latest
texture is prepared, smooth GTK gradients cover the view. The independent
visualizer is off by default. Both modes use measurements from the existing
playback worker.
Each analysis window is timestamped against the playback clock. Spectrum
displays the three band levels. Wave maps short, consecutive segments of
decoded audio to points on a single contour. A rolling energy envelope moves
deformations along it, while sustained energy drives the slower motion. The
halo follows sustained sound, variations in the envelope, and gradual
swells. A broadband attack adds a brief pulse. GTK interpolates between
measurements, and a fallback wakes the backdrop if the frame clock stalls.
Legacy audio-reactive backgrounds still map to Wave, and configurations that
stored separate Wave frequency accents load without those fields.
The effects can run over the system background or a cover-derived background.
Now Playing fits the wave around the cover and adapts the spectrum to the
available space. In a split layout the details pane blurs a bounded portion of
the cached static backdrop behind its controls and text. When the window
is maximized or fullscreen, equal vertical insets keep the pane centered.
The detail surface can use spare space to the right of the centered layout
without changing the original player allocation.
The list of similar tracks can use that wider detail allocation. The shared
track pane briefly softens a snapshot of the previous view while awaiting
new artwork. The live view fades in once artwork settles or a short deadline
is reached. Departing controls cannot accept input. High Contrast and Reduced
Motion present the new view immediately. High Contrast also restores the
untreated panel backdrop. An opt-in enables the compact
Spectrum in Karin Mini for either active Now Playing visualization.
Each presentation releases its analysis subscription on pause, eases to a
visible, steady resting state, then stops requesting animation frames.
Muting audio, hiding or minimizing the presentation, enabling Reduced Motion,
or enabling High Contrast also releases the subscription and hides the effect.

Karin's navigation, controls and titles use bundled Montserrat. Secondary
metadata, lyrics and numeric readouts use bundled Inter Variable. Test the
fonts used for actual Cyrillic glyphs and digits at normal and HiDPI scales.
Native window chrome and embedded sign-in keep the platform typography.

The collection overview reads the account-scoped liked and playlist feeds
used by the full sections. Preview playback uses the same loaded occurrence
and queue context as the full liked list. When their feed revisions differ,
both views use the collection index's track identity rule to match the playing
entry across bare and album-qualified IDs. A duplicate still needs its original
position and agreement in the overlapping positions. Two preview columns share a
horizontal viewport with arrow navigation when the window is narrow. Playable
rows retain their accessible full text and scroll overflowing titles and artist
credits on hover or focus when animations are enabled.

Home shows the current track in a compact panel above a looping carousel of
personal Wave presets. A click on the track opens Now Playing. Horizontal
swipes move the cover and metadata together in a stationary card and use the
shared transport to skip forward or back. The moving content follows GTK's
animation setting. The square cards keep their size as the window grows,
leaving space below the carousel. Karin reads the validated account's advertised
Wave settings. Each card identifies its mode with a symbol
selected from the normalized category and tag, and starts a session through the
shared player.
The default card starts the ordinary personal Wave. Home highlights the active
carousel preset and uses it as the center anchor. The default card is the
initial anchor when no active preset matches. The looping copies stay mounted
through resizing, and the viewport settles after GTK allocates it. Refresh updates the choices
without starting a session. Mouse-wheel, primary-button drag, buttons and
keyboard navigation share the carousel. A drag is claimed after the horizontal
threshold so it cannot accidentally start playback.

[PR #63](https://github.com/tracerxbrhd/karin/pull/63) adds «Что послушать»
after Home. «Для вас» shows the account’s playlists, tracks and releases. When
landing supplies playlists without embedded tracks, a separate request samples
tracks from the first two playlists and labels their provenance. The two shelves
for playlists and tracks share a row on wide content and stack at narrow widths.
Wave scenarios use directly visible category filters, service artwork when
available, and a width-driven grid. Entries without artwork use a text action.
«Тренды» shows mixes, releases, an editorial shelf and a ranked chart preview.
Mix cards route to typed catalog tags or Wave categories. Catalog tags are
resolved to playlist IDs and native playlist tiles. Opening a cover reuses the
normal detail route. Playing a chart track loads the returned chart order into
the common queue. Discovery rails use finite scroll, pointer drag, horizontal
wheel or Shift+wheel, and native keyboard focus. Vertical wheel scrolls the page.
Sources keep their last successful content during a refresh and drop outstanding
results on account change. Empty shelves are omitted. Pins and local ordering
use a separate private account-bound record removed through the forget barrier. Track,
artist, album and playlist Wave actions retain their usual source admission.
The Liked Tracks Wave shortcut uses the existing collection seed.

The header Back action unwinds the current overlay or nested catalog route
before restoring the previous primary section and scroll position. The
navigation history is bounded and cleared on account teardown. The main header
keeps its Back icon at compact widths and includes the label when space allows.
The top navigation adds spacing between its four labeled tabs at wide widths.
Primary navigation and the two Discovery tabs blend their GTK stack pages
briefly. The selected page owns focus, requests and navigation state as soon
as it is selected, and only that page receives pointer input. Track feeds save
their scroll before the outgoing page can be remeasured during the transition.
Reduced Motion and High Contrast select the next page immediately
([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).

The app menu and Ctrl+O accept public track and album links from
`https://music.yandex.ru` and `https://music.yandex.com`. The explicit
`karin --open-link URL` command and the desktop handler for
`karin-music://catalog/` hand the same typed route to the running instance.
The handler registers only the Karin scheme. Only the numeric catalog route
survives parsing. Artist, playlist and redirect links require separate routes.
Signed-out Karin keeps the latest request in memory and resolves it after
normal account validation. An album-qualified track must appear in that
album's catalog result. Opening a link changes the detail view. Playback
starts when the user chooses Listen.

The footer and Home track open Now Playing inside the same window. The view
slides up over the workspace and slides down on Back or Escape. GTK follows
the system animation setting. The shared pane stays attached to the outgoing
view until the transition ends, then returns to the workspace. Focus returns to
the opening control. The heading uses native window controls. Window closing
follows the opt-in tray behavior. The regular workspace retains its page, scroll and
side panel intent. The heading shows the admitted playback source across tabs,
including the selected Wave preset. Restored queues recover their typed source
without storing display titles. Now Playing borrows the existing Info, Lyrics
and Queue surface in the expanded layout and follows the active synchronized
lyric line. The details enter from the right, slide horizontally between tabs
and leave to the right when the player is selected. Its blur follows the panel's
translated allocation even when playback is paused. Section and playback state
update immediately. Reduced Motion and High Contrast skip the slide
([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).
The cover always sits above the transport. Automatic layout can show
a detail panel next to the player in a wide window. The player eases between
centered and split widths as details slide in or out, and shifts with transitions
into and out of the wider Lyrics section.
Single-section layout gives each view the full space. The former horizontal
setting loads as single-section layout.
Now Playing, Mini and the footer share the player's transport, queue order,
volume and verified reaction state. Dislike sits before Shuffle, and Like sits
after Repeat in each transport. The volume icon reflects the current level,
shows the percentage and opens the slider on click. Wheel adjustments use the
same control and display the new level immediately. Karin saves the whole
percentage in the profile's preferences. Queue controls are available for
editable playback contexts. Now Playing preserves the saved regular side panel
preference. The compact footer keeps its seek bar below transport at every
width so the control stays in the same place when the layout changes
([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).

Discord Rich Presence is enabled for new profiles and can be disabled under
Integrations. Earlier settings files represented an unchecked switch by omitting
the field. The loader preserves that state and saves both choices explicitly.
The app menu can temporarily hide Discord activity for the current Karin
process. It retires the current IPC session and suppresses updates until the
toggle is switched off or Karin exits. Switching it off resumes Discord only
when the saved integration preference is enabled. Playback, MPRIS and Music
service events use their normal paths.
While enabled and visible, Karin sends `Idling` without track metadata at
startup and after playback stops. A paused track remains visible for up to
five minutes measured from the confirmed pause. The IPC worker replaces that
activity at the deadline even without another playback event. Resuming sends
track activity immediately ([PR #63](https://github.com/tracerxbrhd/karin/pull/63)).
The worker sends track, transport and seek events
without periodic position updates. The title links to the public album-track
page. Collection selectors with an album suffix must match the track's
catalog album metadata. The artist and distinct album share one line, and the
cover uses an eligible public image URL.
Flatpak grants read-only access to `xdg-run/discord-ipc-0` and
`xdg-run/app/com.discordapp.Discord`.
When the native Discord socket is missing or stale, the worker uses a short-lived
instance of the same Flatpak to open the current socket and pass back its file
descriptor. This refreshes the file mount without new permissions or restarting
playback. The worker verifies the peer UID before any Discord exchange. A peer
outside the sandbox's PID namespace can have PID zero.

Close to tray is opt-in. Karin hides the existing window only after its
StatusNotifierItem is registered with a host. A hidden window holds the
application open so playback and media controls keep using the same controller.
The tray icon toggles Karin Mini. Middle-click toggles playback and vertical
scroll adjusts the shared volume. Mini hides when focus leaves it, allowing its
native popovers to finish first. While mapped, Mini reads the same player's
state and sends commands to that player. Mini puts reactions and volume beside
transport to fit tighter tray layouts
([PR #63](https://github.com/tracerxbrhd/karin/pull/63)). When the tray supplies
screen coordinates, Mini opens inward from the nearest edge of that output,
using Wayland Layer Shell where available or placement through an X11 window
manager. Without a usable position and backend, the window manager places
Mini as an ordinary window. The tray menu, ordinary application activation
and Mini's Open Karin button present the main window. Losing the
host closes Mini and restores a hidden main window. On Plasma the panel's D-Bus
name also tracks host availability because the watcher can outlive the panel.
Explicit quit and update restart follow the normal window and persistence
shutdown.

## Application updates

Karin checks the public GitHub release before Music sign-in. Native directs
users to the release for manual replacement. For Flatpak, the SHA-256 in the
release notes binds the pinned Pages record to its release, source commit,
App ID, ref, OSTree commit and signing fingerprint. Flatpak verifies the
repository signature.

The host UpdateMonitor schedules discovery. While the Portal checks a verified
release, the dialog can open Karin in the system software manager or open the
release page. Versions and actions sit outside the scrolling release notes.
Karin requests in-app installation when the Portal reports the matching commit,
then checks the installed commit before offering restart and verifies it after
restart. A system update is needed when sandbox permissions expand. Production
verification of the in-app transition after 0.8.3 is tracked in
[#40](https://github.com/tracerxbrhd/karin/issues/40).
[Release and update instructions](BUILDING.md#stable-flatpak-channel)

## Decision history

Record changes to these contracts under the relevant heading with the reason
and a link to the deciding PR. The [original decision records](https://github.com/tracerxbrhd/karin/tree/36ac6820d619fb9aa6c7e235a445ef66f55c610e/docs/adr)
remain available in the 0.8.3 source tree.

### Foundation Update

| Contract | Decision and verification |
| --- | --- |
| Token lifetime and durable account data | The earlier flow could treat a local clock expiry like confirmed refusal of the current session. Keep separate outcomes at the service boundary and check the account and generation before the GTK owner schedules cleanup. Revisit after a provider-supported refresh or revocation mechanism is available. The loopback catalog and native persistence fixtures exercise expiry, refusal and retired replies. Local decision `e049f63`. |
| Playback intent and desktop state | Ordinary Play, Retry and Restore now share data-only selection and continuation rules. This preserves one queue and engine, exact occurrence identity through source changes and the version 1 snapshot format. Headless playback-intent tests and native Retry and MPRIS fixtures exercise the rule and effect boundaries. Local decisions `ef52dc3`, `c09800b`, `11050d0`, `31fa3eb`. |
| Playback during protected sign-in save | The protected save barrier previously blocked manual network Play. Preserve the refusal fence for the current validated account and keep cache admission and cold restore behind the credential barrier. The native process-restart fixture holds the save while starting and seeking a stream. The resolver-to-engine regression covers completion before preparation and source retirement on logout. Local decisions `0562093` and `dfa7505`. |
| Saved account label | Karin 1.0.0 saved its placeholder as display text. Rendering either known placeholder in the current locale keeps the saved-profile format intact. The compatibility test checks that reading and presenting a record leaves its bytes intact. Local decision `9a33500`. |
| Offline continuation | A filtered offline restore used to replace the durable queue on quit. The GTK continuation owner holds the version 1 snapshot and uses a playable view. An explicit queue edit can supersede it. A surviving selected occurrence still updates its position and paused state. The persistence fixture covers a missing current occurrence, quit and online restore. Local decision `8a407d4`. |

### KORE workspace decision

The local KORE extraction makes the shared implementation buildable by future
clients independently of the Linux application. The eight paths above retain
their existing desktop owners for platform effects and keep continuation and
credential formats compatible with 1.0.0. The workspace dependency runs from
`karin` to `kore`.
