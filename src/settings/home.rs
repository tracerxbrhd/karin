// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal account-bound shortcuts. A saved scenario is never a request seed.

use super::*;
use crate::{cache::AccountScope, music::validate_id};
use ring::digest::{SHA256, digest};
use std::num::NonZeroU64;

const FILE: &str = "home.json";
const MAX_BYTES: u64 = 20 * 1024;
const MAX_HISTORY: usize = 12;
pub(crate) const MAX_PINS: usize = 8;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum ItemId {
    Album { id: String },
    Playlist { owner: String, kind: String },
    PersonalWave,
    LikedWave,
    AdvertisedWave { id: String },
    CatalogWave { selector: CatalogWave },
}

/// This record holds a normalized catalog selector only. The player still
/// confirms support through its normal station admission path on every start.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum CatalogWave {
    Track { id: NonZeroU64 },
    Album { id: NonZeroU64 },
    Artist { id: NonZeroU64 },
    Playlist { owner: NonZeroU64, kind: NonZeroU64 },
}

impl ItemId {
    fn valid(&self) -> bool {
        let numeric = |id: &str| {
            id.bytes().all(|byte| byte.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0)
        };
        match self {
            Self::Album { id } | Self::AdvertisedWave { id } => validate_id(id).is_ok(),
            Self::Playlist { owner, kind } => numeric(owner) && numeric(kind),
            Self::PersonalWave | Self::LikedWave | Self::CatalogWave { .. } => true,
        }
    }

    pub(crate) fn is_collection(&self) -> bool {
        matches!(self, Self::Album { .. } | Self::Playlist { .. })
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) id: ItemId,
    pub(crate) title: String,
}

impl Entry {
    pub(crate) fn new(id: ItemId, title: &str) -> Option<Self> {
        if !id.valid() {
            return None;
        }
        let title = title
            .split_whitespace()
            .flat_map(|word| {
                word.chars()
                    .filter(|character| !character.is_control())
                    .chain(std::iter::once(' '))
            })
            .take(120)
            .collect::<String>();
        let title = title.trim().to_owned();
        (!title.is_empty()).then_some(Self { id, title })
    }

    fn valid(&self) -> bool {
        Self::new(self.id.clone(), &self.title).as_ref() == Some(self)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Visit {
    item: Entry,
    opens: u8,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pins: Vec<Entry>,
    visits: Vec<Visit>,
}

impl Profile {
    pub(crate) fn pins(&self) -> &[Entry] {
        &self.pins
    }

    pub(crate) fn recent(&self) -> impl Iterator<Item = &Entry> {
        self.visits.iter().map(|visit| &visit.item)
    }

    pub(crate) fn frequent(&self) -> impl Iterator<Item = &Entry> {
        let mut visits: Vec<_> = self.visits.iter().filter(|visit| visit.opens > 1).collect();
        visits.sort_by_key(|visit| std::cmp::Reverse(visit.opens));
        visits.into_iter().map(|visit| &visit.item)
    }

    pub(crate) fn pinned(&self, id: &ItemId) -> bool {
        self.pins.iter().any(|item| &item.id == id)
    }

    pub(crate) fn toggle_pin(&mut self, item: Entry) -> bool {
        if let Some(index) = self.pins.iter().position(|pin| pin.id == item.id) {
            self.pins.remove(index);
        } else if self.pins.len() < MAX_PINS {
            self.pins.push(item);
        } else {
            return false;
        }
        true
    }

    pub(crate) fn record(&mut self, item: Entry) {
        if item.id.is_collection() {
            self.add_visit(item, 1);
        }
    }

    fn add_visit(&mut self, item: Entry, opens: u8) {
        let old = self
            .visits
            .iter()
            .position(|visit| visit.item.id == item.id)
            .map_or(0, |index| self.visits.remove(index).opens);
        if let Some(pin) = self.pins.iter_mut().find(|pin| pin.id == item.id) {
            pin.title.clone_from(&item.title);
        }
        self.visits.insert(
            0,
            Visit {
                item,
                opens: old.saturating_add(opens),
            },
        );
        self.visits.truncate(MAX_HISTORY);
    }

    /// Opens can arrive while the account's initial read is pending.
    pub(crate) fn merge_visits(&mut self, newer: Self) {
        for visit in newer.visits.into_iter().rev() {
            self.add_visit(visit.item, visit.opens);
        }
    }

    fn valid(&self) -> bool {
        self.pins.len() <= MAX_PINS
            && self.visits.len() <= MAX_HISTORY
            && self.pins.iter().enumerate().all(|(index, item)| {
                item.valid() && !self.pins[..index].iter().any(|pin| pin.id == item.id)
            })
            && self.visits.iter().enumerate().all(|(index, visit)| {
                visit.opens != 0
                    && visit.item.id.is_collection()
                    && visit.item.valid()
                    && !self.visits[..index]
                        .iter()
                        .any(|previous| previous.item.id == visit.item.id)
            })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    account: [u8; 32],
    profile: Profile,
}

fn account_key(scope: &AccountScope) -> [u8; 32] {
    let mut context = b"Karin Home account v1\0".to_vec();
    context.extend_from_slice(&scope.audio_cache_key());
    digest(&SHA256, &context)
        .as_ref()
        .try_into()
        .expect("SHA256 length")
}

pub(crate) struct Write {
    settings: SettingsStore,
    revision: u64,
}

impl Write {
    fn current(&self) -> bool {
        self.settings.0.home_revision.load(Ordering::Acquire) == self.revision
    }

    pub(crate) fn save(
        self,
        scope: &AccountScope,
        profile: Profile,
    ) -> Result<bool, SettingsError> {
        let account = account_key(scope);
        let _operation = self
            .settings
            .0
            .operations
            .lock()
            .map_err(|_| SettingsError::Unavailable)?;
        if !self.current() {
            return Ok(false);
        }
        if !profile.valid() {
            return Err(SettingsError::InvalidPreferences);
        }
        let bytes = serde_json::to_vec(&Envelope {
            version: 1,
            account,
            profile,
        })
        .map_err(|_| SettingsError::InvalidPreferences)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(SettingsError::InvalidPreferences);
        }
        let directory = self
            .settings
            .directory(true)?
            .ok_or(SettingsError::Unavailable)?;
        write_record(&directory, FILE, &bytes, || self.current())
    }

    pub(crate) fn clear(self) -> Result<(), SettingsError> {
        let _operation = self
            .settings
            .0
            .operations
            .lock()
            .map_err(|_| SettingsError::Unavailable)?;
        if !self.current() {
            return Err(SettingsError::Superseded);
        }
        if let Some(directory) = self.settings.directory(false)?
            && open_record(&directory, FILE)?.is_some()
        {
            rustix::fs::unlinkat(&directory, FILE, AtFlags::empty())
                .map_err(|_| SettingsError::Unavailable)?;
            directory
                .sync_all()
                .map_err(|_| SettingsError::Unavailable)?;
        }
        Ok(())
    }
}

impl SettingsStore {
    pub(crate) fn load_home(&self, scope: &AccountScope) -> Result<Profile, SettingsError> {
        let _operation = self
            .0
            .operations
            .lock()
            .map_err(|_| SettingsError::Unavailable)?;
        let Some(directory) = self.directory(false)? else {
            return Ok(Profile::default());
        };
        let Some(file) = open_record(&directory, FILE)? else {
            return Ok(Profile::default());
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| SettingsError::Unavailable)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Ok(Profile::default());
        }
        let profile = serde_json::from_slice::<Envelope>(&bytes)
            .ok()
            .filter(|data| {
                data.version == 1 && data.account == account_key(scope) && data.profile.valid()
            })
            .map_or_else(Profile::default, |data| data.profile);
        Ok(profile)
    }

    pub(crate) fn reserve_home_write(&self) -> Result<Write, SettingsError> {
        let previous = self
            .0
            .home_revision
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| SettingsError::Unavailable)?;
        Ok(Write {
            settings: self.clone(),
            revision: previous + 1,
        })
    }
}
