// SPDX-License-Identifier: GPL-3.0-or-later
//! Refusal and recovery decisions over facts supplied by the durable cache.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkDisposition {
    /// This guard has lost account or lifetime ownership.
    Retired,
    /// The provider confirmed an access refusal.
    Refused,
    /// The current record remains unavailable without revalidation.
    Held,
    /// The marker belongs to a live, clean check.
    Temporary,
}

impl NetworkDisposition {
    pub fn classify(current: bool, denied: bool, retain: bool) -> Self {
        match (current, denied, retain) {
            (false, _, _) => Self::Retired,
            (true, true, _) => Self::Refused,
            (true, false, true) => Self::Held,
            (true, false, false) => Self::Temporary,
        }
    }

    /// During an active check, only the publication made by the exact live
    /// cache and budget generations can be opened.
    pub fn admits_publication(
        self,
        publication: Option<(u64, u64)>,
        cache_generation: u64,
        budget_generation: u64,
    ) -> bool {
        self == Self::Temporary && publication == Some((cache_generation, budget_generation))
    }
}

/// A normal shutdown can finish an already-owned clean check. Clear, logout,
/// and account retirement withdraw ownership before stored data is touched.
pub fn owns_recovery(same_lifetime: bool, clearing: bool, shutdown: bool) -> bool {
    same_lifetime && (!clearing || shutdown)
}

#[cfg(test)]
mod tests {
    use super::{NetworkDisposition as Disposition, *};

    #[test]
    fn only_a_current_clean_publication_is_readable_while_a_guard_is_live() {
        let saved = Some((4, 9));
        let clean = Disposition::classify(true, false, false);
        assert!(clean.admits_publication(saved, 4, 9));
        assert!(!clean.admits_publication(saved, 5, 9));
        assert!(!clean.admits_publication(saved, 4, 10));
        assert!(!clean.admits_publication(None, 4, 9));
        for denied_or_retiring in [
            Disposition::classify(true, true, false),
            Disposition::classify(true, false, true),
            Disposition::classify(false, false, false),
        ] {
            assert!(!denied_or_retiring.admits_publication(saved, 4, 9));
        }
    }

    #[test]
    fn denial_takes_precedence_for_the_current_owner_and_retired_owners_cannot_recover() {
        assert_eq!(
            Disposition::classify(true, true, true),
            Disposition::Refused
        );
        assert_eq!(
            Disposition::classify(false, true, true),
            Disposition::Retired
        );
        assert!(owns_recovery(true, false, false));
        assert!(owns_recovery(true, true, true));
        assert!(!owns_recovery(true, true, false));
        assert!(!owns_recovery(false, false, false));
        assert!(!owns_recovery(false, true, true));
    }
}
