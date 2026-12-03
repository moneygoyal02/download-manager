//! The downloads of an engine that are at work, and the ways one of them is told to end
//! (docs/download-engine.md, section 3; docs/phase-4c-plan.md, section 4.4).
//!
//! A download is told to end in one of three ways, and all three do the same to it while it runs:
//! every connection is told to end and hands the bytes it holds to the writer, a last checkpoint
//! is taken, the file is closed, and the record gets the state. They differ in the state it comes
//! to rest in, and in who takes it up again:
//!
//! | Told by | Rests as | Taken up again by |
//! |---|---|---|
//! | The user: pause | `paused` | Resume, and "resume all" |
//! | The user: stop; or nobody holds the download any more | `stopped` | An explicit start only |
//! | The engine, which ends in order | `queued` | The next start |
//!
//! The telling itself is the stop signal the engine has had since Phase 4A, a flag that every
//! connection watches. What is new is beside it: which of the three was meant.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use tokio::sync::{Notify, watch};

use crate::records::DownloadId;

/// How a download that was told to end comes to rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Ending {
    /// The engine ends in order. The download is queued again and runs at the next start.
    Quit = 1,
    /// The user paused it.
    Pause = 2,
    /// The user stopped it, or nobody holds it any more.
    Stop = 3,
}

/// What a download was told, if it was told anything. When several things were said, the
/// user's word counts before the engine's, and a stop before a pause.
#[derive(Debug, Default)]
pub(crate) struct Asked(AtomicU8);

impl Asked {
    pub(crate) fn say(&self, ending: Ending) {
        self.0.fetch_max(ending as u8, Ordering::AcqRel);
    }

    /// What was meant by the stop signal. A signal that nobody explained is a stop: it is what
    /// a download sees when its handle is let go of.
    pub(crate) fn meant(&self) -> Ending {
        match self.0.load(Ordering::Acquire) {
            1 => Ending::Quit,
            2 => Ending::Pause,
            _ => Ending::Stop,
        }
    }
}

struct Entry {
    key: u64,
    /// The id of the download, once it is on record.
    id: Arc<OnceLock<DownloadId>>,
    /// The stop signal. Held weakly: the download's handle owns it, and a handle that is let go
    /// of must still close it.
    stop: Weak<watch::Sender<bool>>,
    asked: Arc<Asked>,
}

/// The downloads of an engine that have been started and have not ended.
#[derive(Default)]
pub(crate) struct Running {
    downloads: Mutex<Vec<Entry>>,
    next_key: AtomicU64,
    /// Told whenever a download has ended.
    one_ended: Notify,
    /// The engine has begun to end in order. A download that is started from here on is told
    /// so at once.
    ending: AtomicBool,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Running")
            .field("downloads", &self.count())
            .field("ending", &self.ending.load(Ordering::Acquire))
            .finish()
    }
}

impl Running {
    fn downloads(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.downloads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A download is at work from here until the place that is returned is let go of.
    pub(crate) fn enter(
        self: &Arc<Self>,
        id: &Arc<OnceLock<DownloadId>>,
        stop: &Arc<watch::Sender<bool>>,
        asked: &Arc<Asked>,
    ) -> Place {
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        self.downloads().push(Entry {
            key,
            id: Arc::clone(id),
            stop: Arc::downgrade(stop),
            asked: Arc::clone(asked),
        });
        // Looked at after the download is on the list: an engine that begins to end at this
        // moment either finds the download there or is found here to be ending.
        if self.ending.load(Ordering::Acquire) {
            asked.say(Ending::Quit);
            stop.send_replace(true);
        }
        Place {
            running: Arc::clone(self),
            key,
        }
    }

    /// As [`Running::enter`], for a download that is on record already and is taken up again.
    /// `None` if that download is at work: a download does not run twice.
    pub(crate) fn enter_recorded(
        self: &Arc<Self>,
        id: DownloadId,
        stop: &Arc<watch::Sender<bool>>,
        asked: &Arc<Asked>,
    ) -> Option<(Place, Arc<OnceLock<DownloadId>>)> {
        let cell = Arc::new(OnceLock::from(id));
        let key = {
            // Looked for and put on the list in one go, so that of two who ask at the same
            // moment one finds the other.
            let mut downloads = self.downloads();
            if downloads.iter().any(|entry| entry.id.get() == Some(&id)) {
                return None;
            }
            let key = self.next_key.fetch_add(1, Ordering::Relaxed);
            downloads.push(Entry {
                key,
                id: Arc::clone(&cell),
                stop: Arc::downgrade(stop),
                asked: Arc::clone(asked),
            });
            key
        };
        if self.ending.load(Ordering::Acquire) {
            asked.say(Ending::Quit);
            stop.send_replace(true);
        }
        Some((
            Place {
                running: Arc::clone(self),
                key,
            },
            cell,
        ))
    }

    /// How many downloads are at work.
    pub(crate) fn count(&self) -> usize {
        self.downloads().len()
    }

    /// Whether the download that is on record as `id` is at work.
    pub(crate) fn holds(&self, id: DownloadId) -> bool {
        self.downloads().iter().any(|entry| entry.id.get() == Some(&id))
    }

    /// Tells every download to end in order, and returns when all of them have: each has taken
    /// its last checkpoint, closed its file, and put on record that it is queued. From here on
    /// the engine starts nothing.
    pub(crate) async fn end_all(&self) {
        self.ending.store(true, Ordering::Release);
        for entry in self.downloads().iter() {
            entry.asked.say(Ending::Quit);
            if let Some(stop) = entry.stop.upgrade() {
                stop.send_replace(true);
            }
            // A download whose handle is gone has been told to stop already.
        }
        loop {
            let ended = self.one_ended.notified();
            tokio::pin!(ended);
            // Listening before looking, so that a download that ends between the two is heard.
            ended.as_mut().enable();
            if self.downloads().is_empty() {
                return;
            }
            ended.await;
        }
    }
}

/// The place of one download among those that are at work. It ends when this is let go of.
pub(crate) struct Place {
    running: Arc<Running>,
    key: u64,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.running.downloads().retain(|entry| entry.key != self.key);
        self.running.one_ended.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    struct Held {
        id: Arc<OnceLock<DownloadId>>,
        stop: Arc<watch::Sender<bool>>,
        told: watch::Receiver<bool>,
        asked: Arc<Asked>,
        place: Place,
    }

    fn enter(running: &Arc<Running>) -> Held {
        let id = Arc::new(OnceLock::new());
        let (stop, told) = watch::channel(false);
        let stop = Arc::new(stop);
        let asked = Arc::new(Asked::default());
        let place = running.enter(&id, &stop, &asked);
        Held {
            id,
            stop,
            told,
            asked,
            place,
        }
    }

    #[test]
    fn the_users_word_counts_before_the_engines_and_a_stop_before_a_pause() {
        let asked = Asked::default();
        // A signal that nobody explained is a stop.
        assert_eq!(asked.meant(), Ending::Stop);

        let asked = Asked::default();
        asked.say(Ending::Quit);
        assert_eq!(asked.meant(), Ending::Quit);
        asked.say(Ending::Pause);
        assert_eq!(asked.meant(), Ending::Pause);
        // The engine ending does not undo a pause.
        asked.say(Ending::Quit);
        assert_eq!(asked.meant(), Ending::Pause);
        asked.say(Ending::Stop);
        asked.say(Ending::Pause);
        assert_eq!(asked.meant(), Ending::Stop);
    }

    #[test]
    fn a_download_is_at_work_while_it_holds_its_place() {
        let running = Arc::new(Running::default());
        let first = enter(&running);
        let second = enter(&running);
        assert_eq!(running.count(), 2);

        // It is found by its id once it is on record, and not before.
        assert!(!running.holds(DownloadId::new(7)));
        first.id.set(DownloadId::new(7)).unwrap();
        assert!(running.holds(DownloadId::new(7)));
        assert!(!running.holds(DownloadId::new(8)));

        drop(first.place);
        assert_eq!(running.count(), 1);
        assert!(!running.holds(DownloadId::new(7)));
        drop(second.place);
        assert_eq!(running.count(), 0);
    }

    #[test]
    fn a_download_that_is_at_work_is_not_entered_a_second_time() {
        let running = Arc::new(Running::default());
        let (stop, _told) = watch::channel(false);
        let stop = Arc::new(stop);
        let asked = Arc::new(Asked::default());
        let id = DownloadId::new(4);

        let (place, cell) = running.enter_recorded(id, &stop, &asked).expect("nobody runs it");
        assert_eq!(cell.get(), Some(&id));
        assert!(running.holds(id));
        // While it is at work, nobody else can take it up.
        assert!(running.enter_recorded(id, &stop, &asked).is_none());
        assert_eq!(running.count(), 1);
        // Another download can be.
        let other = running.enter_recorded(DownloadId::new(5), &stop, &asked);
        assert!(other.is_some());
        // And when it has ended, it can be taken up again.
        drop(place);
        assert!(running.enter_recorded(id, &stop, &asked).is_some());
    }

    #[tokio::test]
    async fn an_engine_that_ends_tells_every_download_and_waits_for_all_of_them() {
        let running = Arc::new(Running::default());
        let first = enter(&running);
        let second = enter(&running);
        // The user has paused the second already: that stays what it was told.
        second.asked.say(Ending::Pause);

        let ending = tokio::spawn({
            let running = Arc::clone(&running);
            async move { running.end_all().await }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!ending.is_finished());
        assert!(*first.told.borrow() && *second.told.borrow());
        assert_eq!(first.asked.meant(), Ending::Quit);
        assert_eq!(second.asked.meant(), Ending::Pause);

        drop(first.place);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!ending.is_finished());
        drop(second.place);
        tokio::time::timeout(Duration::from_secs(2), ending)
            .await
            .expect("the engine ended when its last download had")
            .unwrap();

        // From here on a download that is started is told at once.
        let late = enter(&running);
        assert!(*late.told.borrow());
        assert_eq!(late.asked.meant(), Ending::Quit);
        drop(late.place);
        // And an engine with nothing at work ends at once.
        tokio::time::timeout(Duration::from_secs(2), running.end_all())
            .await
            .expect("nothing to wait for");
    }

    #[tokio::test]
    async fn a_handle_that_is_let_go_of_still_closes_the_signal() {
        let running = Arc::new(Running::default());
        let held = enter(&running);
        let mut told = held.told.clone();
        // The list holds the signal weakly, so letting go of it here is the last of it.
        drop(held.stop);
        assert!(told.changed().await.is_err());
        assert_eq!(held.asked.meant(), Ending::Stop);

        // The engine ends: there is nobody to tell, and it waits for the download all the same.
        let ending = tokio::spawn({
            let running = Arc::clone(&running);
            async move { running.end_all().await }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!ending.is_finished());
        drop(held.place);
        tokio::time::timeout(Duration::from_secs(2), ending)
            .await
            .expect("the engine ended")
            .unwrap();
    }
}
