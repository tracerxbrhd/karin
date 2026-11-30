<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Working on Karin

Karin is a native Linux client for Yandex Music. Read [Architecture](docs/ARCHITECTURE.md)
before changing a contract and record the reason and PR in the relevant section.

## Application contracts

- Keep one `MusicService`, `MusicQueue`, and `PlaybackController`.
  Run blocking I/O and parsing off GTK. Bound work and discard stale results.
- Use the existing provider with isolated WebKitGTK sessions and exact navigation, callback, and state checks.
  Keep TLS and sandboxing enabled. Never read passwords or the DOM, import sessions, or persist cookies.
- Validate the Music account before accepting credentials. Use protected storage or memory-only sign-in.
  Preserve cancellation, logout cleanup, and retry. Refresh and revocation require provider support.
- Keep secrets, private account data, cookies, and signed media URLs out of logs, errors, and D-Bus.
  Use synthetic fixtures for cloud work, CI, and GitHub. Get permission before publishing private captures.
- Keep the resolver's origin, path, and protection checks. Keep credentials off CDNs and respect DRM.
  Preserve cache account scope, budget, integrity checks, revalidation, atomic writes, and Clear/Disable.
- Preserve queue occurrences and source identity. Report actual playback through MPRIS.
  Confirm writes with a readback and avoid replaying ambiguous POSTs. Wave uses the shared player.
  External lyrics require consent and stay in memory. Respect reduced motion and focus restoration.

## Checks and publication

- Follow [Development checks](docs/BUILDING.md#development-checks) and test with Rust 1.98.1 and stable.
  Keep the minimum Rust version and existing test assertions intact.
- Use native input for affected [UI checks](docs/BUILDING.md#ui-verification).
  Report the tested revision and distinguish fixtures from live service, package, and desktop checks.
- Get authorization before force-pushing, merging, tagging, publishing a release, or submitting to a store.
  Verify final-commit CI and package identity before publication.
- Follow [Licensing](docs/LICENSING.md) for notices, provider attribution, and corresponding source.
  OAuth registration, service access, and distribution rights each have separate requirements.
