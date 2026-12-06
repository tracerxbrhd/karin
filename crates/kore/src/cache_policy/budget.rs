// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared quota, reservations and eviction order over scanned record facts.

use std::{collections::BTreeMap, sync::Arc, time::SystemTime};

const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Metadata,
    Artwork,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BudgetError {
    #[error("Caching is disabled")]
    Disabled,
    #[error("Cache budget or disk reserve is exhausted")]
    Limit,
    #[error("Cache storage is unavailable")]
    Unavailable,
    #[error("Cache budget input is invalid")]
    InvalidInput,
    #[error("Cache budget operation was retired")]
    Cancelled,
}

type Result<T> = std::result::Result<T, BudgetError>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReservationKind {
    New,
    ReplaceAudio,
    UpdateSidecar,
    RestoreSidecar,
}

impl ReservationKind {
    fn can_run_disabled(self) -> bool {
        self == Self::RestoreSidecar
    }
}

#[derive(Clone)]
struct Pending<K> {
    key: K,
    bytes: u64,
    category: Category,
}

pub struct Budget<K> {
    owner: Arc<()>,
    enabled: bool,
    limit: Option<u64>,
    generation: u64,
    serial: u64,
    pending: BTreeMap<u64, Pending<K>>,
}

pub struct ReservationPlan<K> {
    owner: Arc<()>,
    generation: u64,
    serial: u64,
    reserved: u64,
    limit: Option<u64>,
    pending: Vec<Pending<K>>,
    request: Pending<K>,
    kind: ReservationKind,
}

pub struct PreparedReservation<K> {
    owner: Arc<()>,
    generation: u64,
    serial: u64,
    request: Pending<K>,
    kind: ReservationKind,
}

pub struct ReservationTicket {
    owner: Arc<()>,
    id: u64,
    generation: u64,
    upper: u64,
    kind: ReservationKind,
}

impl ReservationTicket {
    pub fn check_size(&self, actual: u64) -> Result<()> {
        if actual > self.upper || actual == 0 {
            return Err(BudgetError::InvalidInput);
        }
        Ok(())
    }
}

impl<K: Clone + Eq> Budget<K> {
    pub fn new(enabled: bool, limit: Option<u64>) -> Result<Self> {
        if limit == Some(0) {
            return Err(BudgetError::InvalidInput);
        }
        Ok(Self {
            owner: Arc::new(()),
            enabled,
            limit,
            generation: 1,
            serial: 0,
            pending: BTreeMap::new(),
        })
    }

    pub fn configure(&mut self, enabled: bool, limit: Option<u64>) -> Result<()> {
        if limit == Some(0) {
            return Err(BudgetError::InvalidInput);
        }
        if (self.enabled, self.limit) != (enabled, limit) {
            self.enabled = enabled;
            self.limit = limit;
            self.generation = self.generation.wrapping_add(1).max(1);
        }
        Ok(())
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn trim_snapshot(&self) -> (Option<u64>, Vec<K>) {
        (
            self.limit,
            self.pending
                .values()
                .map(|pending| pending.key.clone())
                .collect(),
        )
    }

    /// Take a stable quota and reservation snapshot before scanning storage.
    /// The caller serializes scans and admission while permitting configuration
    /// and cancellation to advance the live state.
    pub fn plan(
        &self,
        key: K,
        category: Category,
        upper: u64,
        kind: ReservationKind,
    ) -> Result<ReservationPlan<K>> {
        if !self.enabled && !kind.can_run_disabled() {
            return Err(BudgetError::Disabled);
        }
        if upper == 0 || (category != Category::Audio && kind != ReservationKind::New) {
            return Err(BudgetError::InvalidInput);
        }
        if self.pending.values().any(|entry| entry.key == key) {
            return Err(BudgetError::Limit);
        }
        let reserved = self
            .pending
            .values()
            .try_fold(upper, |bytes, entry| bytes.checked_add(entry.bytes))
            .ok_or(BudgetError::Limit)?;
        Ok(ReservationPlan {
            owner: Arc::clone(&self.owner),
            generation: self.generation,
            serial: self.serial,
            reserved,
            limit: self.limit,
            pending: self.pending.values().cloned().collect(),
            request: Pending {
                key,
                bytes: upper,
                category,
            },
            kind,
        })
    }

    /// Admit after disk checks and eviction. Policy changes retire the plan.
    pub fn admit(&mut self, plan: PreparedReservation<K>) -> Result<ReservationTicket> {
        if (!self.enabled && !plan.kind.can_run_disabled())
            || !Arc::ptr_eq(&plan.owner, &self.owner)
            || plan.generation != self.generation
            || plan.serial != self.serial
        {
            return Err(BudgetError::Cancelled);
        }
        self.serial = self.serial.checked_add(1).ok_or(BudgetError::Limit)?;
        let ticket = ReservationTicket {
            owner: plan.owner,
            id: self.serial,
            generation: plan.generation,
            upper: plan.request.bytes,
            kind: plan.kind,
        };
        self.pending.insert(ticket.id, plan.request);
        Ok(ticket)
    }

    pub fn validate(&self, ticket: &ReservationTicket) -> Result<()> {
        if (!self.enabled && !ticket.kind.can_run_disabled())
            || !Arc::ptr_eq(&ticket.owner, &self.owner)
            || ticket.generation != self.generation
            || !self.pending.contains_key(&ticket.id)
        {
            return Err(BudgetError::Cancelled);
        }
        Ok(())
    }

    pub fn release(&mut self, ticket: &ReservationTicket) {
        if Arc::ptr_eq(&ticket.owner, &self.owner) {
            self.pending.remove(&ticket.id);
        }
    }
}

impl<K: Eq> ReservationPlan<K> {
    pub fn reserved_bytes(&self) -> u64 {
        self.reserved
    }

    pub fn make_room(
        self,
        scan: &mut Scan<K>,
        remove: impl FnMut(&Record<K>) -> Result<()>,
    ) -> Result<PreparedReservation<K>> {
        if self.kind == ReservationKind::RestoreSidecar {
            self.check_existing_target(scan)?;
            if let Some(limit) = self.limit
                && scan.total()?.saturating_add(self.reserved) > limit
            {
                return Err(BudgetError::Limit);
            }
        } else {
            if self.kind == ReservationKind::UpdateSidecar {
                self.check_existing_target(scan)?;
            }
            self.evict(scan, remove)?;
        }
        Ok(PreparedReservation {
            owner: self.owner,
            generation: self.generation,
            serial: self.serial,
            request: self.request,
            kind: self.kind,
        })
    }

    fn check_existing_target(&self, scan: &Scan<K>) -> Result<()> {
        if !scan.records.iter().any(|record| {
            record.key == self.request.key && record.category == self.request.category
        }) {
            return Err(BudgetError::Unavailable);
        }
        Ok(())
    }

    fn evict(
        &self,
        scan: &mut Scan<K>,
        remove: impl FnMut(&Record<K>) -> Result<()>,
    ) -> Result<()> {
        let target = &self.request;
        // Large in-flight audio leaves admission room for small metadata
        // inside the same quota.
        let floor = if target.category == Category::Audio
            || self
                .pending
                .iter()
                .any(|pending| pending.category == Category::Audio)
        {
            self.limit.map_or(0, metadata_floor)
        } else {
            0
        };
        let small = scan
            .metadata_bytes()
            .saturating_add(
                self.pending
                    .iter()
                    .filter(|pending| pending.category == Category::Metadata)
                    .map(|pending| pending.bytes)
                    .sum::<u64>(),
            )
            .saturating_add(if target.category == Category::Metadata {
                target.bytes
            } else {
                0
            });
        let held_floor = floor.saturating_sub(small);
        scan.evict(
            self.limit,
            self.reserved.saturating_add(held_floor),
            |key| {
                (self.kind != ReservationKind::New && *key == target.key)
                    || self.pending.iter().any(|pending| pending.key == *key)
            },
            Some(target.category),
            remove,
        )
    }
}

pub struct Record<K> {
    pub key: K,
    pub bytes: u64,
    pub category: Category,
    pub modified: SystemTime,
}

pub struct Scan<K> {
    pub records: Vec<Record<K>>,
    pub staging: u64,
}

impl<K> Scan<K> {
    pub fn total(&self) -> Result<u64> {
        self.records
            .iter()
            .try_fold(self.staging, |bytes, record| {
                bytes.checked_add(record.bytes)
            })
            .ok_or(BudgetError::Limit)
    }

    fn metadata_bytes(&self) -> u64 {
        self.records
            .iter()
            .filter(|record| record.category == Category::Metadata)
            .fold(0u64, |bytes, record| bytes.saturating_add(record.bytes))
    }

    /// Apply eviction in policy order. The caller validates and deletes the
    /// individual record before reporting success.
    pub fn evict(
        &mut self,
        limit: Option<u64>,
        reserved: u64,
        protected: impl Fn(&K) -> bool,
        incoming: Option<Category>,
        mut remove: impl FnMut(&Record<K>) -> Result<()>,
    ) -> Result<()> {
        let Some(limit) = limit else {
            return Ok(());
        };
        let reserved = reserved.saturating_add(self.staging);
        // Audio cannot evict useful last metadata. Metadata can reclaim large
        // audio first, so a streaming writer cannot starve the small records.
        self.records.sort_by_key(|record| {
            (
                if incoming == Some(Category::Metadata) {
                    match record.category {
                        Category::Audio => 0,
                        Category::Artwork => 1,
                        Category::Metadata => 2,
                    }
                } else {
                    0
                },
                record.modified,
            )
        });
        let mut completed = self
            .records
            .iter()
            .try_fold(0u64, |bytes, record| bytes.checked_add(record.bytes))
            .ok_or(BudgetError::Limit)?;
        let mut small = self.metadata_bytes();
        let floor = metadata_floor(limit);
        let mut removed = Vec::new();
        let mut removal_error = None;
        for (index, record) in self.records.iter().enumerate() {
            if completed.saturating_add(reserved) <= limit {
                break;
            }
            if protected(&record.key) {
                continue;
            }
            if incoming == Some(Category::Audio)
                && record.category == Category::Metadata
                && small.saturating_sub(record.bytes) < floor
            {
                continue;
            }
            if let Err(error) = remove(record) {
                removal_error = Some(error);
                break;
            }
            if record.category == Category::Metadata {
                small = small.saturating_sub(record.bytes);
            }
            completed = completed.saturating_sub(record.bytes);
            removed.push(index);
        }
        for index in removed.into_iter().rev() {
            self.records.remove(index);
        }
        if let Some(error) = removal_error {
            return Err(error);
        }
        if completed.saturating_add(reserved) > limit {
            Err(BudgetError::Limit)
        } else {
            Ok(())
        }
    }
}

fn metadata_floor(limit: u64) -> u64 {
    (limit / 8).min(8 * MIB)
}

pub fn check_disk_headroom(available: u64, capacity: u64, reserved: u64) -> Result<()> {
    let margin = (capacity / 100).clamp(64 * MIB, 512 * MIB);
    if available < reserved.saturating_add(margin) {
        Err(BudgetError::Limit)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: &str, category: Category, bytes: u64) -> Record<&str> {
        Record {
            key,
            bytes,
            category,
            modified: SystemTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn retry_after_partial_eviction_skips_records_already_removed() {
        let start = SystemTime::UNIX_EPOCH;
        let mut scan = Scan {
            staging: 0,
            records: (0..3)
                .map(|key| Record {
                    key,
                    bytes: 10,
                    category: Category::Audio,
                    modified: start + std::time::Duration::from_secs(key),
                })
                .collect(),
        };
        let mut visited = Vec::new();
        assert_eq!(
            scan.evict(
                Some(10),
                0,
                |_| false,
                None,
                |record| {
                    visited.push(record.key);
                    if record.key == 1 {
                        Err(BudgetError::Unavailable)
                    } else {
                        Ok(())
                    }
                }
            ),
            Err(BudgetError::Unavailable)
        );
        assert_eq!(scan.total(), Ok(20));
        scan.evict(
            Some(10),
            0,
            |_| false,
            None,
            |record| {
                visited.push(record.key);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(visited, [0, 1, 1]);
        assert_eq!(scan.records.len(), 1);
        assert_eq!(scan.records[0].key, 2);
    }

    #[test]
    fn disabled_budget_can_only_restore_existing_policy_within_quota_and_without_eviction() {
        let mut budget = Budget::new(false, Some(100)).unwrap();
        let mut scan = Scan {
            records: vec![
                record("download", Category::Audio, 90),
                record("image", Category::Artwork, 5),
            ],
            staging: 1,
        };
        let denied = budget.plan(
            "download",
            Category::Audio,
            1,
            ReservationKind::ReplaceAudio,
        );
        assert!(matches!(denied, Err(BudgetError::Disabled)));
        let restore = |key, upper| {
            budget
                .plan(key, Category::Audio, upper, ReservationKind::RestoreSidecar)
                .unwrap()
        };
        assert!(matches!(
            restore("missing", 4).make_room(&mut scan, |_| unreachable!()),
            Err(BudgetError::Unavailable)
        ));
        assert!(matches!(
            restore("download", 5).make_room(&mut scan, |_| unreachable!()),
            Err(BudgetError::Limit)
        ));
        let prepared = restore("download", 4)
            .make_room(&mut scan, |_| unreachable!())
            .unwrap();
        let ticket = budget.admit(prepared).unwrap();
        assert_eq!(ticket.check_size(4), Ok(()));
        assert_eq!(ticket.check_size(5), Err(BudgetError::InvalidInput));
        assert_eq!(budget.validate(&ticket), Ok(()));
        assert_eq!(scan.total(), Ok(96));
    }

    #[test]
    fn prepared_reservations_cannot_cross_budgets_admissions_or_policy_changes() {
        let mut first = Budget::new(true, None).unwrap();
        let mut second = Budget::new(true, None).unwrap();
        let prepare = |budget: &Budget<&'static str>| {
            budget
                .plan("one", Category::Metadata, 7, ReservationKind::New)
                .unwrap()
                .make_room(
                    &mut Scan {
                        records: vec![],
                        staging: 0,
                    },
                    |_| unreachable!(),
                )
                .unwrap()
        };
        assert!(matches!(
            first.admit(prepare(&second)),
            Err(BudgetError::Cancelled)
        ));
        let concurrent = prepare(&first);
        let ticket = first.admit(prepare(&first)).unwrap();
        assert!(matches!(
            first.admit(concurrent),
            Err(BudgetError::Cancelled)
        ));
        let other = second.admit(prepare(&second)).unwrap();
        assert_eq!(second.validate(&ticket), Err(BudgetError::Cancelled));
        second.release(&ticket);
        assert_eq!(second.validate(&other), Ok(()));
        assert!(matches!(
            first.plan("one", Category::Metadata, 2, ReservationKind::New),
            Err(BudgetError::Limit)
        ));
        first.release(&ticket);
        let obsolete = prepare(&first);
        first.configure(true, Some(100)).unwrap();
        assert!(matches!(first.admit(obsolete), Err(BudgetError::Cancelled)));
    }
}
