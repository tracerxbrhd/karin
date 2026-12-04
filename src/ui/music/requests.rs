// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded, independent request lanes: one running and one latest pending job.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Account,
    InitialLibrary,
    Library,
    PlaylistSections,
    Search,
    Detail,
    Delivery,
    LikeRead,
    CurrentLikeRead,
    OwnedPlaylistsMore,
    LikedPlaylistsMore,
    Mutation,
    PlaylistMutation,
    Lyrics,
    Similar,
    CollectionIndex,
    SavedCollection,
    DislikedPreview,
    DislikedArtists,
}
impl Operation {
    fn index(self) -> usize {
        self as usize
    }
    pub(super) fn category(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::InitialLibrary => "initial_library",
            Self::Library => "library",
            Self::PlaylistSections => "playlist_sections",
            Self::Search => "search",
            Self::Detail => "detail",
            Self::Delivery => "delivery",
            Self::LikeRead => "like_read",
            Self::CurrentLikeRead => "current_like_read",
            Self::OwnedPlaylistsMore => "owned_playlists_more",
            Self::LikedPlaylistsMore => "liked_playlists_more",
            Self::Mutation => "library_mutation",
            Self::PlaylistMutation => "playlist_mutation",
            Self::Lyrics => "lyrics",
            Self::Similar => "similar",
            Self::CollectionIndex => "collection_index",
            Self::SavedCollection => "saved_collection",
            Self::DislikedPreview => "disliked_preview",
            Self::DislikedArtists => "disliked_artists",
        }
    }
}

struct Slot<J> {
    latest: u64,
    running: Option<u64>,
    pending: Option<(u64, J)>,
}
impl<J> Default for Slot<J> {
    fn default() -> Self {
        Self {
            latest: 0,
            running: None,
            pending: None,
        }
    }
}

pub(super) struct Requests<J> {
    slots: [Slot<J>; Operation::DislikedArtists as usize + 1],
}
impl<J> Default for Requests<J> {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| Slot::default()),
        }
    }
}
impl<J> Requests<J> {
    pub(super) fn submit(&mut self, operation: Operation, job: J) -> Option<(u64, J)> {
        let slot = &mut self.slots[operation.index()];
        slot.latest = slot.latest.wrapping_add(1);
        let serial = slot.latest;
        if slot.running.is_some() {
            slot.pending = Some((serial, job));
            None
        } else {
            slot.running = Some(serial);
            Some((serial, job))
        }
    }
    pub(super) fn current(&self, operation: Operation, serial: u64) -> bool {
        let slot = &self.slots[operation.index()];
        slot.latest == serial && slot.running == Some(serial)
    }
    pub(super) fn finish(&mut self, operation: Operation, serial: u64) -> Option<(u64, J)> {
        let slot = &mut self.slots[operation.index()];
        if slot.running != Some(serial) {
            return None;
        }
        slot.running = None;
        if let Some((next, job)) = slot.pending.take() {
            slot.running = Some(next);
            Some((next, job))
        } else {
            None
        }
    }
    pub(super) fn invalidate(&mut self, operation: Operation) {
        let slot = &mut self.slots[operation.index()];
        slot.latest = slot.latest.wrapping_add(1);
        slot.pending = None;
    }
    pub(super) fn invalidate_all(&mut self) {
        for operation in [
            Operation::Account,
            Operation::InitialLibrary,
            Operation::Library,
            Operation::PlaylistSections,
            Operation::Search,
            Operation::Detail,
            Operation::Delivery,
            Operation::LikeRead,
            Operation::CurrentLikeRead,
            Operation::OwnedPlaylistsMore,
            Operation::LikedPlaylistsMore,
            Operation::Mutation,
            Operation::PlaylistMutation,
            Operation::Lyrics,
            Operation::Similar,
            Operation::CollectionIndex,
            Operation::SavedCollection,
            Operation::DislikedPreview,
            Operation::DislikedArtists,
        ] {
            self.invalidate(operation);
        }
    }
    /// A retired ticket still owns its worker until completion. Explicit
    /// refreshes must not queue another read behind that occupied lane.
    pub(super) fn occupied(&self, operation: Operation) -> bool {
        let slot = &self.slots[operation.index()];
        slot.running.is_some() || slot.pending.is_some()
    }
    pub(super) fn revision(&self, operation: Operation) -> u64 {
        self.slots[operation.index()].latest
    }
    pub(super) fn active(&self, operation: Operation) -> bool {
        let slot = &self.slots[operation.index()];
        slot.pending.is_some() || slot.running == Some(slot.latest)
    }
    pub(super) fn busy(&self) -> bool {
        self.slots.iter().any(|slot| {
            slot.pending.is_some() || slot.running.is_some_and(|serial| serial == slot.latest)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_refresh_observes_retired_workers_until_the_ticket_finishes() {
        let mut jobs = Requests::default();
        let initial = jobs.revision(Operation::Library);
        let (ticket, _) = jobs.submit(Operation::Library, "in-flight read").unwrap();
        assert_ne!(jobs.revision(Operation::Library), initial);
        assert!(jobs.occupied(Operation::Library));
        jobs.invalidate(Operation::Library);
        assert!(!jobs.active(Operation::Library));
        assert!(jobs.occupied(Operation::Library));
        assert!(jobs.finish(Operation::Library, ticket).is_none());
        assert!(!jobs.occupied(Operation::Library));
    }
    #[test]
    fn independent_actions_dispatch_during_another_request() {
        let mut jobs = Requests::default();
        assert!(jobs.submit(Operation::Library, "library").is_some());
        assert!(jobs.submit(Operation::Search, "search").is_some());
        assert!(jobs.submit(Operation::Detail, "playlist").is_some());
    }
    #[test]
    fn playlist_write_readback_survives_navigation_until_session_retirement() {
        let mut jobs = Requests::default();
        let (write, _) = jobs
            .submit(Operation::PlaylistMutation, "write-once")
            .unwrap();
        for operation in [
            Operation::Detail,
            Operation::PlaylistSections,
            Operation::Search,
        ] {
            let (read, _) = jobs.submit(operation, "read").unwrap();
            jobs.invalidate(operation);
            assert!(!jobs.current(operation, read));
            assert!(jobs.current(Operation::PlaylistMutation, write));
            assert!(jobs.finish(operation, read).is_none());
        }
        // Closing/logout fences the eventual write readback without reissuing
        // the already-sent server operation or releasing a live worker early.
        jobs.invalidate_all();
        assert!(!jobs.current(Operation::PlaylistMutation, write));
        assert!(jobs.finish(Operation::PlaylistMutation, write).is_none());
        assert!(!jobs.busy());
    }
    #[test]
    fn playlist_refresh_survives_unrelated_library_and_like_invalidation() {
        let mut jobs = Requests::default();
        let (refresh, _) = jobs
            .submit(Operation::PlaylistSections, "playlist-refresh")
            .unwrap();
        let (liked, _) = jobs.submit(Operation::Library, "liked-page").unwrap();
        jobs.invalidate(Operation::Library);
        jobs.invalidate(Operation::InitialLibrary);
        assert!(jobs.current(Operation::PlaylistSections, refresh));
        assert!(!jobs.current(Operation::Library, liked));
        assert!(jobs.finish(Operation::PlaylistSections, refresh).is_none());
        let (refresh, _) = jobs
            .submit(Operation::PlaylistSections, "later-refresh")
            .unwrap();
        jobs.invalidate_all();
        assert!(!jobs.current(Operation::PlaylistSections, refresh));
        assert!(jobs.finish(Operation::PlaylistSections, refresh).is_none());
        assert!(jobs.finish(Operation::Library, liked).is_none());
        assert!(!jobs.busy());
    }
    #[test]
    fn playlist_continuations_are_independent_and_teardown_retires_both() {
        let mut jobs = Requests::default();
        let (owned, _) = jobs.submit(Operation::OwnedPlaylistsMore, "owned").unwrap();
        let (liked, _) = jobs.submit(Operation::LikedPlaylistsMore, "liked").unwrap();
        assert!(jobs.current(Operation::OwnedPlaylistsMore, owned));
        assert!(jobs.current(Operation::LikedPlaylistsMore, liked));
        assert!(
            jobs.submit(Operation::OwnedPlaylistsMore, "owned-latest")
                .is_none()
        );
        assert!(jobs.current(Operation::LikedPlaylistsMore, liked));
        jobs.invalidate_all();
        assert!(!jobs.current(Operation::OwnedPlaylistsMore, owned));
        assert!(!jobs.current(Operation::LikedPlaylistsMore, liked));
        assert!(jobs.finish(Operation::OwnedPlaylistsMore, owned).is_none());
        assert!(jobs.finish(Operation::LikedPlaylistsMore, liked).is_none());
        assert!(!jobs.busy());
    }
    #[test]
    fn same_lane_is_bounded_and_latest_query_wins() {
        let mut jobs = Requests::default();
        let (old, _) = jobs.submit(Operation::Search, "old").unwrap();
        assert!(jobs.submit(Operation::Search, "middle").is_none());
        assert!(jobs.submit(Operation::Search, "new").is_none());
        assert!(!jobs.current(Operation::Search, old));
        let (new, value) = jobs.finish(Operation::Search, old).unwrap();
        assert_eq!(value, "new");
        assert!(jobs.current(Operation::Search, new));
        assert!(jobs.finish(Operation::Search, new).is_none());
        assert!(!jobs.busy());
    }
    #[test]
    fn editing_query_or_logout_invalidates_late_work_and_pending_jobs() {
        let mut jobs = Requests::default();
        let (old, _) = jobs.submit(Operation::Search, "old").unwrap();
        jobs.submit(Operation::Search, "pending");
        jobs.invalidate_all();
        assert!(!jobs.current(Operation::Search, old));
        assert!(jobs.finish(Operation::Search, old).is_none());
        let (new, _) = jobs.submit(Operation::Search, "new session").unwrap();
        assert!(!jobs.current(Operation::Search, old));
        assert!(jobs.current(Operation::Search, new));
        assert!(jobs.finish(Operation::Search, old).is_none());
        assert!(jobs.current(Operation::Search, new));
    }
    #[test]
    fn invalidation_hides_obsolete_work_without_releasing_its_lane() {
        let mut jobs = Requests::default();
        let (old, _) = jobs.submit(Operation::Search, "old").unwrap();
        let (detail, _) = jobs.submit(Operation::Detail, "old detail").unwrap();
        jobs.invalidate_all();
        assert!(!jobs.busy());
        assert!(jobs.submit(Operation::Search, "new").is_none());
        assert!(jobs.busy());
        assert!(jobs.finish(Operation::Detail, detail).is_none());
        assert!(jobs.busy());
        let (fresh, value) = jobs.finish(Operation::Search, old).unwrap();
        assert_eq!(value, "new");
        assert!(jobs.current(Operation::Search, fresh));
    }
}
