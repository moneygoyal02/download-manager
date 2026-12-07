//! The downloads that wait for a place, in the order in which places are given
//! (docs/roadmap.md, D51; docs/phase-5a-plan.md, section 2.2).
//!
//! A place is given by priority, and among downloads of one priority to the one that asked
//! first. A download whose file is only to be finished goes before all of them: it holds every
//! byte, needs no connection, and what it needs a place for is short.

use std::collections::{BTreeSet, HashMap};

use ipc_protocol::Priority;

/// Whose turn it is before whose. The order of the variants is the order of the turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Rank {
    /// The file is on the disk and was being finished when the run before ended.
    Finishing,
    High,
    Normal,
    Low,
}

impl From<Priority> for Rank {
    fn from(priority: Priority) -> Self {
        match priority {
            Priority::High => Self::High,
            Priority::Normal => Self::Normal,
            Priority::Low => Self::Low,
        }
    }
}

/// What the user's answer said of how a download is to be taken up, beside that it is to go
/// on. It waits with the download for its turn, and is the service's to remember: an answer the
/// record can hold, a policy for a file of the same name or the word for the local network, is
/// written there and is not repeated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct How {
    /// What was fetched is given up, and the file starts from its first byte.
    pub(crate) start_over: bool,
    /// The file is kept although its digest is not the one it should have.
    pub(crate) keep_despite_mismatch: bool,
}

impl How {
    /// Both: what was said earlier still holds when something more is said.
    const fn and(self, more: Self) -> Self {
        Self {
            start_over: self.start_over || more.start_over,
            keep_despite_mismatch: self.keep_despite_mismatch || more.keep_despite_mismatch,
        }
    }
}

/// A download whose turn has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Next {
    pub(crate) id: u64,
    /// The user asked for it to run: a wait before its next attempt that is on record is not
    /// waited out.
    pub(crate) by_user: bool,
    /// What the user's answer said of how it is taken up.
    pub(crate) how: How,
}

#[derive(Debug, Clone, Copy)]
struct Place {
    rank: Rank,
    /// When it asked, as a number that grows with every asking.
    asked: u64,
    by_user: bool,
    how: How,
}

/// The line of those who wait.
#[derive(Debug, Default)]
pub(crate) struct Waiting {
    line: BTreeSet<(Rank, u64, u64)>,
    places: HashMap<u64, Place>,
    askings: u64,
}

impl Waiting {
    /// Puts a download at the end of the line of its rank. One that waits already keeps the
    /// place it has; it is noted if the user has asked for it now.
    pub(crate) fn push(&mut self, id: u64, rank: Rank, by_user: bool) {
        self.put(id, rank, by_user, How::default());
    }

    /// Puts a download in the line that the user has answered: it is to run, as the answer
    /// says. One that waits already keeps the place it has, and the answer is added to what was
    /// said of it before.
    pub(crate) fn push_answered(&mut self, id: u64, rank: Rank, how: How) {
        self.put(id, rank, true, how);
    }

    fn put(&mut self, id: u64, rank: Rank, by_user: bool, how: How) {
        if let Some(place) = self.places.get_mut(&id) {
            place.by_user |= by_user;
            place.how = place.how.and(how);
            return;
        }
        self.askings += 1;
        let asked = self.askings;
        self.line.insert((rank, asked, id));
        self.places.insert(
            id,
            Place {
                rank,
                asked,
                by_user,
                how,
            },
        );
    }

    /// Takes a download out of the line. Returns whether it was in it.
    pub(crate) fn remove(&mut self, id: u64) -> bool {
        match self.places.remove(&id) {
            Some(place) => {
                self.line.remove(&(place.rank, place.asked, id));
                true
            }
            None => false,
        }
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        self.places.contains_key(&id)
    }

    /// Gives a download that waits another rank. Among those of its new rank it stands where
    /// its asking puts it: a download does not lose its turn by being given another priority,
    /// and does not jump those who asked before it. One whose file is only to be finished
    /// keeps its turn before all others, whatever priority it is given.
    pub(crate) fn rank(&mut self, id: u64, rank: Rank) {
        if let Some(place) = self.places.get_mut(&id)
            && place.rank != Rank::Finishing
        {
            self.line.remove(&(place.rank, place.asked, id));
            place.rank = rank;
            self.line.insert((rank, place.asked, id));
        }
    }

    /// The download whose turn it is, taken out of the line.
    pub(crate) fn pop(&mut self) -> Option<Next> {
        let (_, _, id) = self.line.pop_first()?;
        let place = self.places.remove(&id)?;
        Some(Next {
            id,
            by_user: place.by_user,
            how: place.how,
        })
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.places.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn turns(waiting: &mut Waiting) -> Vec<u64> {
        std::iter::from_fn(|| waiting.pop().map(|next| next.id)).collect()
    }

    /// A download whose turn has come, with no answer of the user's that says how.
    fn next(id: u64, by_user: bool) -> Next {
        Next {
            id,
            by_user,
            how: How::default(),
        }
    }

    #[test]
    fn places_are_given_by_priority_and_then_in_the_order_of_asking() {
        let mut waiting = Waiting::default();
        waiting.push(1, Rank::Normal, false);
        waiting.push(2, Rank::Low, false);
        waiting.push(3, Rank::High, false);
        waiting.push(4, Rank::Normal, false);
        waiting.push(5, Rank::High, false);
        // The file of this one is only to be finished: it goes first, whoever asked before it.
        waiting.push(6, Rank::Finishing, false);
        assert_eq!(waiting.len(), 6);
        assert_eq!(turns(&mut waiting), [6, 3, 5, 1, 4, 2]);
        assert!(waiting.is_empty());
        assert_eq!(waiting.pop(), None);
    }

    #[test]
    fn a_download_that_waits_keeps_its_place_when_it_asks_again() {
        let mut waiting = Waiting::default();
        waiting.push(1, Rank::Normal, false);
        waiting.push(2, Rank::Normal, false);
        // Asked for again, by the user this time, and as if with another priority: it is in the
        // line where it was, and the user's word is noted.
        waiting.push(1, Rank::Low, true);
        assert_eq!(waiting.len(), 2);
        assert_eq!(waiting.pop(), Some(next(1, true)));
        assert_eq!(waiting.pop(), Some(next(2, false)));
    }

    #[test]
    fn what_the_user_answered_waits_with_the_download_for_its_turn() {
        let start_over = How {
            start_over: true,
            ..How::default()
        };
        let keep = How {
            keep_despite_mismatch: true,
            ..How::default()
        };
        let mut waiting = Waiting::default();
        waiting.push(1, Rank::Normal, false);
        waiting.push_answered(2, Rank::Normal, start_over);
        // A file that is kept as it is needs no connection, and goes before the others.
        waiting.push_answered(3, Rank::Finishing, keep);
        // An answer to a download that waits in the line already: it keeps its place, the
        // user's word is noted, and so is the answer.
        waiting.push_answered(1, Rank::High, start_over);
        // Asking for it once more takes nothing of the answer away.
        waiting.push(2, Rank::Normal, true);

        assert_eq!(
            waiting.pop(),
            Some(Next {
                id: 3,
                by_user: true,
                how: keep
            })
        );
        assert_eq!(
            waiting.pop(),
            Some(Next {
                id: 1,
                by_user: true,
                how: start_over
            })
        );
        assert_eq!(
            waiting.pop(),
            Some(Next {
                id: 2,
                by_user: true,
                how: start_over
            })
        );
        // A download that left the line and comes back has nothing of an answer with it.
        waiting.push_answered(4, Rank::Normal, start_over);
        assert!(waiting.remove(4));
        waiting.push(4, Rank::Normal, false);
        assert_eq!(waiting.pop(), Some(next(4, false)));
    }

    #[test]
    fn a_download_that_is_given_another_priority_stands_where_its_asking_puts_it() {
        let mut waiting = Waiting::default();
        for id in 1..=4 {
            waiting.push(id, Rank::Normal, false);
        }
        waiting.push(5, Rank::High, false);
        waiting.push(6, Rank::Finishing, false);
        // The third is raised. It goes before the fifth, which was high all along and asked
        // after it. The first is lowered.
        waiting.rank(3, Rank::High);
        waiting.rank(1, Rank::Low);
        // One whose file is only to be finished stays first, whatever priority it is given.
        waiting.rank(6, Rank::Low);
        // One that does not wait is given nothing.
        waiting.rank(99, Rank::High);
        assert_eq!(turns(&mut waiting), [6, 3, 5, 2, 4, 1]);
    }

    #[test]
    fn a_download_that_leaves_the_line_is_not_given_a_place() {
        let mut waiting = Waiting::default();
        waiting.push(1, Rank::Normal, false);
        waiting.push(2, Rank::Normal, true);
        assert!(waiting.contains(2));
        assert!(waiting.remove(2));
        assert!(!waiting.remove(2));
        assert!(!waiting.contains(2));
        // It comes back at the end, like anybody who asks.
        waiting.push(3, Rank::Normal, false);
        waiting.push(2, Rank::Normal, false);
        assert_eq!(turns(&mut waiting), [1, 3, 2]);
    }

    /// One thing that happens to the line.
    #[derive(Debug, Clone)]
    enum Step {
        Push(u64, u8, bool),
        Remove(u64),
        Rank(u64, u8),
        Pop,
    }

    fn rank_of(number: u8) -> Rank {
        [Rank::Finishing, Rank::High, Rank::Normal, Rank::Low][usize::from(number % 4)]
    }

    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let step = prop_oneof![
            5 => (0_u64..12, any::<u8>(), any::<bool>()).prop_map(|(id, rank, by_user)| Step::Push(id, rank, by_user)),
            1 => (0_u64..12).prop_map(Step::Remove),
            2 => (0_u64..12, any::<u8>()).prop_map(|(id, rank)| Step::Rank(id, rank)),
            3 => Just(Step::Pop),
        ];
        proptest::collection::vec(step, 1..80)
    }

    proptest! {
        /// Whatever happens to the line, the next turn is that of the download of the first
        /// rank that asked first, and a download is in the line once or not at all.
        #[test]
        fn the_line_is_the_plain_list_of_those_who_asked_sorted_by_rank(steps in steps()) {
            let mut waiting = Waiting::default();
            // The same line as a plain list: (id, rank, asked, by the user), in the order of asking.
            let mut plain: Vec<(u64, Rank, u64, bool)> = Vec::new();
            let mut askings = 0_u64;
            for step in steps {
                match step {
                    Step::Push(id, rank, by_user) => {
                        waiting.push(id, rank_of(rank), by_user);
                        match plain.iter_mut().find(|(known, ..)| *known == id) {
                            Some(place) => place.3 |= by_user,
                            None => {
                                askings += 1;
                                plain.push((id, rank_of(rank), askings, by_user));
                            }
                        }
                    }
                    Step::Remove(id) => {
                        let was_there = plain.iter().any(|(known, ..)| *known == id);
                        prop_assert_eq!(waiting.remove(id), was_there);
                        plain.retain(|(known, ..)| *known != id);
                    }
                    Step::Rank(id, rank) => {
                        waiting.rank(id, rank_of(rank));
                        if let Some(place) = plain.iter_mut().find(|(known, ..)| *known == id)
                            && place.1 != Rank::Finishing
                        {
                            place.1 = rank_of(rank);
                        }
                    }
                    Step::Pop => {
                        let first = plain.iter().copied().min_by_key(|(_, rank, asked, _)| (*rank, *asked));
                        let expected = first.map(|(id, _, _, by_user)| next(id, by_user));
                        prop_assert_eq!(waiting.pop(), expected);
                        if let Some((id, ..)) = first {
                            plain.retain(|(known, ..)| *known != id);
                        }
                    }
                }
                prop_assert_eq!(waiting.len(), plain.len());
                prop_assert_eq!(waiting.is_empty(), plain.is_empty());
                for (id, ..) in &plain {
                    prop_assert!(waiting.contains(*id));
                }
            }
        }
    }
}
