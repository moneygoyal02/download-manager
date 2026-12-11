//! Lists: every window against a plain filter, sort and cut in memory; the two ways to a window
//! against each other; what the statements are answered from; and a history of 100,000
//! downloads, listed and timed, and once more with what happened to each download, where a
//! start on it, the cut of that history and a snapshot are timed (docs/database.md, sections 6
//! and 8; docs/phase-5a-plan.md, section 9, the engine's side of S12). Last, what a note in the
//! history of every download adds to the database (docs/database.md, section 3.4).

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ipc_protocol::{
    ConflictPolicy, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, NoteKind, Priority,
    RangeSupport,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use rusqlite::{Connection, StatementStatus, params, params_from_iter};
use tokio::sync::oneshot;

use crate::downloads::{self, folded_name};
use crate::events::{self, EventKind, EventRetention, Occasion, StateChange};
use crate::lists::{self, Statement, Way};
use crate::{
    Database, DownloadPatch, DownloadRow, Durability, LIST_TEXT_LIMIT, LIST_WINDOW_LIMIT, ListOrder,
    ListQuery, ListSort, ListWindow, NewDownload, RequestedBy, SegmentRow, Snapshot, StateCounts,
    StorageError,
};

fn scratch_database() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let path = folder.path().join("test.sqlite3");
    (folder, path)
}

/// Opens the file directly, outside the crate's own threads, to fill or inspect it.
fn raw(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

/// Every download, the newest first, in one window of `length` rows.
fn newest_first(length: u32) -> ListQuery {
    ListQuery {
        states: None,
        text: None,
        sort: ListSort::Added,
        order: ListOrder::Descending,
        offset: 0,
        length,
    }
}

// ---------------------------------------------------------------------------------------------
// The model: a list as anyone would make it from all the rows in memory.
// ---------------------------------------------------------------------------------------------

/// A text as names are compared, said the way the standard library says it: in lowercase, where
/// the sigma that ends a Greek word has a form of its own, and then that form as the other one.
fn in_one_case(text: &str) -> String {
    text.to_lowercase().replace('ς', "σ")
}

fn matches(row: &DownloadRow, query: &ListQuery) -> bool {
    let in_a_state = query
        .states
        .as_ref()
        .is_none_or(|states| states.contains(&row.status));
    let holds_the_text = query.text.as_deref().is_none_or(|text| {
        in_one_case(&row.file_name).contains(&in_one_case(text))
            || row.url.to_ascii_lowercase().contains(&text.to_ascii_lowercase())
    });
    in_a_state && holds_the_text
}

/// The order of an ascending list: by the key, and by the number where the key is the same.
/// What is not known comes first: `None` is less than every `Some`.
fn in_order(left: &DownloadRow, right: &DownloadRow, sort: ListSort) -> Ordering {
    let by_the_key = match sort {
        ListSort::Added => left.created_at.cmp(&right.created_at),
        ListSort::Name => in_one_case(&left.file_name).cmp(&in_one_case(&right.file_name)),
        ListSort::Size => left.total_size.cmp(&right.total_size),
        ListSort::State => left.status.as_str().cmp(right.status.as_str()),
        ListSort::Completed => left.completed_at.cmp(&right.completed_at),
    };
    by_the_key.then(left.id.cmp(&right.id))
}

fn expected(all: &[DownloadRow], query: &ListQuery) -> ListWindow {
    let mut matching: Vec<&DownloadRow> = all.iter().filter(|row| matches(row, query)).collect();
    matching.sort_by(|left, right| in_order(left, right, query.sort));
    if query.order == ListOrder::Descending {
        matching.reverse();
    }
    let rows = matching
        .iter()
        .skip(usize::try_from(query.offset).unwrap())
        .take(query.length as usize)
        .map(|row| (*row).clone())
        .collect();
    ListWindow {
        rows,
        matching: matching.len() as u64,
    }
}

const EVERY_OTHER_WAY: [Way; 3] = [
    Way::Walked,
    Way::GatheredThroughTheStates,
    Way::GatheredFromTheTable,
];

async fn listed(database: &Database, query: &ListQuery, way: Way) -> ListWindow {
    let asked = query.clone();
    database
        .reader
        .call(move |connection| lists::window(connection, &asked, way))
        .await
        .unwrap()
}

/// The window by the way the crate chooses, and by every other way there is. All must be the
/// same window.
async fn listed_every_way(database: &Database, query: &ListQuery) -> ListWindow {
    let chosen = database.list_downloads(query.clone()).await.unwrap();
    for way in EVERY_OTHER_WAY {
        assert_eq!(listed(database, query, way).await, chosen, "{query:?}, {way:?}");
    }
    chosen
}

// ---------------------------------------------------------------------------------------------
// Downloads put on record directly, with every value chosen.
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Given {
    name: String,
    address: String,
    state: DownloadState,
    size: Option<u64>,
    added: i64,
    completed: Option<i64>,
}

impl Given {
    fn new(name: &str, state: DownloadState) -> Self {
        Self {
            name: name.to_owned(),
            address: format!("https://files.example/{name}"),
            state,
            size: None,
            added: 0,
            completed: None,
        }
    }

    fn address(mut self, address: &str) -> Self {
        address.clone_into(&mut self.address);
        self
    }

    fn size(mut self, size: u64) -> Self {
        self.size = Some(size);
        self
    }

    fn added(mut self, added: i64) -> Self {
        self.added = added;
        self
    }

    fn completed(mut self, completed: i64) -> Self {
        self.completed = Some(completed);
        self
    }
}

/// Replaces what is on record by `given`. The numbers start at 1, in the order of `given`.
fn put(connection: &Connection, given: &[Given]) {
    connection.execute_batch("BEGIN; DELETE FROM downloads;").unwrap();
    {
        let mut insert = connection
            .prepare_cached(
                "INSERT INTO downloads
                   (id, url, filename, name_folded, destination, total_size, status, created_at, updated_at,
                    url_hash, completed_at)
                 VALUES (?1, ?2, ?3, ?4, 'C:\\Downloads', ?5, ?6, ?7, ?7, 0, ?8)",
            )
            .unwrap();
        for (index, download) in given.iter().enumerate() {
            insert
                .execute(params![
                    i64::try_from(index).unwrap() + 1,
                    download.address,
                    download.name,
                    folded_name(&download.name),
                    download.size.map(|size| i64::try_from(size).unwrap()),
                    download.state.as_str(),
                    download.added,
                    download.completed,
                ])
                .unwrap();
        }
    }
    connection.execute_batch("COMMIT;").unwrap();
}

fn names(window: &ListWindow) -> Vec<&str> {
    window.rows.iter().map(|row| row.file_name.as_str()).collect()
}

// ---------------------------------------------------------------------------------------------
// What a list is, by example.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_window_is_cut_from_the_downloads_that_match_and_the_count_is_of_all_of_them() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    put(
        &raw(&path),
        &[
            Given::new("a.iso", DownloadState::Completed).added(10),
            Given::new("b.zip", DownloadState::Failed).added(20),
            Given::new("c.pdf", DownloadState::Completed).added(30),
            Given::new("d.mp4", DownloadState::Downloading).added(40),
            Given::new("e.exe", DownloadState::Completed).added(50),
        ],
    );

    // Everything, the newest first.
    let window = listed_every_way(&database, &newest_first(10)).await;
    assert_eq!(names(&window), ["e.exe", "d.mp4", "c.pdf", "b.zip", "a.iso"]);
    assert_eq!(window.matching, 5);

    // A window in the middle: two rows, with one in front of them.
    let middle = ListQuery {
        offset: 1,
        length: 2,
        ..newest_first(0)
    };
    let window = listed_every_way(&database, &middle).await;
    assert_eq!(names(&window), ["d.mp4", "c.pdf"]);
    assert_eq!(window.matching, 5);

    // One state, and a group of states. The count is of the downloads in them.
    let completed = ListQuery {
        states: Some(vec![DownloadState::Completed]),
        ..newest_first(2)
    };
    let window = listed_every_way(&database, &completed).await;
    assert_eq!(names(&window), ["e.exe", "c.pdf"]);
    assert_eq!(window.matching, 3);
    let unfinished = ListQuery {
        states: Some(vec![
            DownloadState::Downloading,
            DownloadState::Failed,
            // Named twice: it counts once.
            DownloadState::Failed,
        ]),
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &unfinished).await;
    assert_eq!(names(&window), ["d.mp4", "b.zip"]);
    assert_eq!(window.matching, 2);

    // A window in the second half of the list is read from behind and given in the order of
    // the list all the same.
    let near_the_end = ListQuery {
        offset: 2,
        length: 2,
        ..newest_first(0)
    };
    let window = listed_every_way(&database, &near_the_end).await;
    assert_eq!(names(&window), ["c.pdf", "b.zip"]);
    assert_eq!(
        lists::from_the_nearer_end(&near_the_end, 5),
        (
            ListQuery {
                order: ListOrder::Ascending,
                offset: 1,
                ..near_the_end.clone()
            },
            true
        )
    );

    // Where the list ends, the window is shorter; beyond its end it is empty. The count is the
    // same.
    let at_the_end = ListQuery {
        offset: 4,
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &at_the_end).await;
    assert_eq!((names(&window), window.matching), (vec!["a.iso"], 5));
    let beyond = ListQuery {
        offset: 5,
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &beyond).await;
    assert_eq!((window.rows.len(), window.matching), (0, 5));
    let far_beyond = ListQuery {
        offset: u64::MAX,
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &far_beyond).await;
    assert_eq!((window.rows.len(), window.matching), (0, 5));

    // A window of no rows gives the count alone, and a list of no states holds nothing.
    let window = listed_every_way(&database, &newest_first(0)).await;
    assert_eq!((window.rows.len(), window.matching), (0, 5));
    let no_states = ListQuery {
        states: Some(Vec::new()),
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &no_states).await;
    assert_eq!((window.rows.len(), window.matching), (0, 0));

    // The rows are the records, whole.
    let window = listed_every_way(&database, &newest_first(1)).await;
    assert_eq!(
        window.rows[0],
        database.download(window.rows[0].id).await.unwrap().unwrap().row
    );
}

#[tokio::test]
async fn a_group_with_the_complete_downloads_is_counted_by_what_it_leaves_out() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let fill = raw(&path);
    // What that way of counting rests on: every download is in one state of the vocabulary.
    // Here is one in each, three that are complete, and the table takes no other word.
    let mut given: Vec<Given> = DownloadState::ALL
        .iter()
        .map(|state| Given::new(state.as_str(), *state))
        .collect();
    given.push(Given::new("second", DownloadState::Completed));
    given.push(Given::new("third", DownloadState::Completed));
    put(&fill, &given);
    let another_word = fill.execute(
        "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash)
         VALUES ('http://example.org/a', '', 'C:\\Downloads', 'another', 0, 0, 0)",
        [],
    );
    assert!(another_word.is_err());

    let every_state = DownloadState::ALL.to_vec();
    let all_but = |left_out: &[DownloadState]| -> Vec<DownloadState> {
        every_state
            .iter()
            .copied()
            .filter(|state| !left_out.contains(state))
            .collect()
    };
    for (states, matching) in [
        (vec![DownloadState::Completed], 3),
        (vec![DownloadState::Completed, DownloadState::Failed], 4),
        (all_but(&[DownloadState::Queued]), 12),
        (all_but(&[DownloadState::Queued, DownloadState::Paused]), 11),
        // Every state there is: every download.
        (every_state.clone(), 13),
        // And without the complete ones, counted as they are.
        (all_but(&[DownloadState::Completed]), 10),
        (vec![DownloadState::Failed], 1),
    ] {
        for length in [0, 5] {
            let query = ListQuery {
                states: Some(states.clone()),
                ..newest_first(length)
            };
            let window = listed_every_way(&database, &query).await;
            assert_eq!(window.matching, matching, "{states:?}");
            assert_eq!(
                window.rows.len() as u64,
                matching.min(u64::from(length)),
                "{states:?}"
            );
        }
    }
}

/// The counts as anyone would make them: every record read, and each put with its state.
fn plainly_counted(connection: &Connection) -> StateCounts {
    let mut statement = connection
        .prepare("SELECT status, count(*) FROM downloads NOT INDEXED GROUP BY status")
        .unwrap();
    let found: Vec<(String, i64)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let of_each: Vec<(DownloadState, u64)> = DownloadState::ALL
        .iter()
        .map(|state| {
            let in_it = found
                .iter()
                .find(|(word, _)| word == state.as_str())
                .map_or(0, |(_, count)| u64::try_from(*count).unwrap());
            (*state, in_it)
        })
        .collect();
    // No download is in a state that is none of the vocabulary.
    assert!(
        found
            .iter()
            .all(|(word, _)| DownloadState::ALL.iter().any(|state| state.as_str() == word)),
        "{found:?}"
    );
    let all: i64 = connection
        .query_row("SELECT count(*) FROM downloads NOT INDEXED", [], |row| row.get(0))
        .unwrap();
    StateCounts {
        all: u64::try_from(all).unwrap(),
        of_each,
    }
}

#[tokio::test]
async fn the_downloads_of_each_state_are_counted_as_a_plain_count_counts_them() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let fill = raw(&path);

    // Nothing on record: no download in any state, and every state is named.
    let none = database.count_downloads().await.unwrap();
    assert_eq!(none.all, 0);
    assert_eq!(
        none.of_each,
        DownloadState::ALL
            .iter()
            .map(|state| (*state, 0))
            .collect::<Vec<_>>()
    );
    assert_eq!(none, plainly_counted(&fill));

    // One in each state, as many more as its place in the vocabulary says, and three more
    // that are complete.
    let mut given: Vec<Given> = Vec::new();
    for (place, state) in DownloadState::ALL.iter().enumerate() {
        for number in 0..=place {
            given.push(Given::new(&format!("{state}-{number}"), *state));
        }
    }
    for number in 0..3 {
        given.push(Given::new(&format!("more-{number}"), DownloadState::Completed));
    }
    put(&fill, &given);
    let counted = database.count_downloads().await.unwrap();
    assert_eq!(counted, plainly_counted(&fill));
    assert_eq!(counted.all, given.len() as u64);
    for (place, state) in DownloadState::ALL.iter().enumerate() {
        let more = if *state == DownloadState::Completed { 3 } else { 0 };
        assert_eq!(counted.of(*state), place as u64 + 1 + more, "{state}");
    }
    // Every state once, in the order of the vocabulary, and the numbers add up.
    assert_eq!(
        counted
            .of_each
            .iter()
            .map(|(state, _)| *state)
            .collect::<Vec<_>>(),
        DownloadState::ALL
    );
    assert_eq!(
        counted.of_each.iter().map(|(_, count)| count).sum::<u64>(),
        counted.all
    );

    // A history in which nothing is complete, and one in which everything is: the state that
    // is counted by what the others leave is right at both ends.
    fill.execute("DELETE FROM downloads WHERE status = 'completed'", [])
        .unwrap();
    let without_the_complete = database.count_downloads().await.unwrap();
    assert_eq!(without_the_complete, plainly_counted(&fill));
    assert_eq!(without_the_complete.of(DownloadState::Completed), 0);
    fill.execute("UPDATE downloads SET status = 'completed'", [])
        .unwrap();
    let all_complete = database.count_downloads().await.unwrap();
    assert_eq!(all_complete, plainly_counted(&fill));
    assert_eq!(all_complete.of(DownloadState::Completed), all_complete.all);
    assert!(all_complete.all > 0);
}

#[tokio::test]
async fn the_counts_follow_every_write_that_goes_through_the_crate() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let look = raw(&path);

    let first = database
        .add_download(wanted("http://example.org/a", None))
        .await
        .unwrap();
    let second = database
        .add_download(wanted("http://example.org/b", None))
        .await
        .unwrap();
    let counted = database.count_downloads().await.unwrap();
    assert_eq!((counted.all, counted.of(DownloadState::Queued)), (2, 2));

    for (id, state) in [
        (first, DownloadState::Downloading),
        (second, DownloadState::Paused),
        (first, DownloadState::Completed),
    ] {
        database
            .update_download(id, DownloadPatch::new().status(state), Durability::Full)
            .await
            .unwrap();
        assert_eq!(database.count_downloads().await.unwrap(), plainly_counted(&look));
    }
    let counted = database.count_downloads().await.unwrap();
    assert_eq!(
        (
            counted.all,
            counted.of(DownloadState::Completed),
            counted.of(DownloadState::Paused),
            counted.of(DownloadState::Queued)
        ),
        (2, 1, 1, 0)
    );

    database.remove_downloads(vec![first]).await.unwrap();
    let counted = database.count_downloads().await.unwrap();
    assert_eq!(counted, plainly_counted(&look));
    assert_eq!((counted.all, counted.of(DownloadState::Completed)), (1, 0));
}

#[test]
fn the_counts_of_any_history_are_those_of_a_plain_count() {
    let runtime = one_thread();
    let mut runner = TestRunner::new(without_files(32));
    runner
        .run(&proptest::collection::vec(any_download(), 0..60), |given| {
            let (_folder, path) = scratch_database();
            let database = Database::open(&path).unwrap();
            let fill = raw(&path);
            put(&fill, &given);
            let counted = runtime.block_on(database.count_downloads()).unwrap();
            prop_assert_eq!(&counted, &plainly_counted(&fill));
            prop_assert_eq!(counted.all, given.len() as u64);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn each_key_sorts_by_what_it_names_and_then_by_the_number() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    put(
        &raw(&path),
        &[
            // 1 and 4 are alike in everything a list can be sorted by.
            Given::new("beta.zip", DownloadState::Paused).size(300).added(7),
            Given::new("Alpha.zip", DownloadState::Completed)
                .size(100)
                .added(9)
                .completed(50),
            // Its size is not known, and it is not complete.
            Given::new("gamma.zip", DownloadState::Queued).added(8),
            Given::new("beta.zip", DownloadState::Paused).size(300).added(7),
            Given::new("alpha.zip", DownloadState::Completed)
                .size(200)
                .added(3)
                .completed(40),
        ],
    );
    let ids = |window: &ListWindow| window.rows.iter().map(|row| row.id).collect::<Vec<i64>>();

    for (sort, ascending) in [
        (ListSort::Added, [5, 1, 4, 3, 2]),
        // Letters in either case are alike: `Alpha` and `alpha` follow each other by number.
        (ListSort::Name, [2, 5, 1, 4, 3]),
        // What is not known comes before everything that is.
        (ListSort::Size, [3, 2, 5, 1, 4]),
        // By the word: completed, paused, queued.
        (ListSort::State, [2, 5, 1, 4, 3]),
        (ListSort::Completed, [1, 3, 4, 5, 2]),
    ] {
        let query = ListQuery {
            sort,
            order: ListOrder::Ascending,
            ..newest_first(10)
        };
        let window = listed_every_way(&database, &query).await;
        assert_eq!(ids(&window), ascending, "{sort:?}");

        // Descending is the same list read from its end, the downloads that are alike too.
        let query = ListQuery {
            order: ListOrder::Descending,
            ..query
        };
        let window = listed_every_way(&database, &query).await;
        let mut descending = ascending;
        descending.reverse();
        assert_eq!(ids(&window), descending, "{sort:?}, descending");
    }
}

#[tokio::test]
async fn a_text_is_looked_for_in_the_name_and_in_the_address() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    put(
        &raw(&path),
        &[
            Given::new("Ubuntu-24.04.iso", DownloadState::Completed)
                .address("https://releases.example/Noble/ubuntu-24.04.iso?token=AbC"),
            Given::new("ДОКУМЕНТ.pdf", DownloadState::Completed).address("https://files.example/d/1"),
            Given::new("100%_done\\now.txt", DownloadState::Paused)
                .address("https://files.example/q?a=100%25&b=x_y"),
            Given::new("report.pdf", DownloadState::Failed)
                .address("https://Files.Example/Reports/Ärger.pdf"),
            Given::new("", DownloadState::Queued).address("https://files.example/unnamed"),
        ],
    );
    let found = async |text: &str| {
        let query = ListQuery {
            text: Some(text.to_owned()),
            sort: ListSort::Added,
            order: ListOrder::Ascending,
            ..newest_first(10)
        };
        let window = listed_every_way(&database, &query).await;
        assert_eq!(window.matching, window.rows.len() as u64);
        window.rows.iter().map(|row| row.id).collect::<Vec<i64>>()
    };

    // In the name, in either case.
    assert_eq!(found("ubuntu").await, [1]);
    assert_eq!(found("UBUNTU-24").await, [1]);
    assert_eq!(found(".PDF").await, [2, 4]);
    // Also where the letters are not those of English.
    assert_eq!(found("документ").await, [2]);
    assert_eq!(found("Документ").await, [2]);
    // In the address: its host, its path and what follows the question mark, the letters A to
    // Z in either case.
    assert_eq!(found("releases.example").await, [1]);
    assert_eq!(found("/noble/").await, [1]);
    assert_eq!(found("TOKEN=abc").await, [1]);
    assert_eq!(found("reports").await, [4]);
    // Every other character of an address matches itself, and nothing else.
    assert_eq!(found("Ärger").await, [4]);
    assert_eq!(found("ärger").await, Vec::<i64>::new());
    // A download without a name is found by its address.
    assert_eq!(found("unnamed").await, [5]);

    // The characters that mean something to `LIKE` mean themselves here.
    assert_eq!(found("%").await, [3]);
    assert_eq!(found("100%").await, [3]);
    assert_eq!(found("_").await, [3]);
    assert_eq!(found("x_y").await, [3]);
    assert_eq!(found("xzy").await, Vec::<i64>::new());
    assert_eq!(found("\\").await, [3]);
    assert_eq!(found("done\\NOW").await, [3]);
    assert_eq!(found("%25&").await, [3]);

    // A text that nothing holds, and one with a character no name and no address holds.
    assert_eq!(found("nothing has this").await, Vec::<i64>::new());
    assert_eq!(found("ubuntu\0").await, Vec::<i64>::new());
    assert_eq!(found("\0").await, Vec::<i64>::new());
    // A text of no characters is no text: every download has it.
    assert_eq!(found("").await, [1, 2, 3, 4, 5]);

    // With states, both must hold.
    let query = ListQuery {
        states: Some(vec![DownloadState::Failed, DownloadState::Paused]),
        text: Some("pdf".to_owned()),
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &query).await;
    assert_eq!((names(&window), window.matching), (vec!["report.pdf"], 1));
}

#[tokio::test]
async fn a_window_or_a_text_beyond_its_limit_is_refused() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    put(&raw(&path), &[Given::new("a.bin", DownloadState::Queued)]);

    let window = database
        .list_downloads(newest_first(LIST_WINDOW_LIMIT))
        .await
        .unwrap();
    assert_eq!(window.rows.len(), 1);
    let refused = database.list_downloads(newest_first(LIST_WINDOW_LIMIT + 1)).await;
    assert!(
        matches!(
            refused,
            Err(StorageError::WindowTooLong {
                limit: 500,
                length: 501
            })
        ),
        "{refused:?}"
    );

    let with_text = |length: usize| ListQuery {
        text: Some("é".repeat(length / 2)),
        ..newest_first(10)
    };
    let window = database.list_downloads(with_text(LIST_TEXT_LIMIT)).await.unwrap();
    assert_eq!((window.rows.len(), window.matching), (0, 0));
    let refused = database.list_downloads(with_text(LIST_TEXT_LIMIT + 2)).await;
    assert!(
        matches!(
            refused,
            Err(StorageError::SearchTextTooLong {
                limit: 1024,
                length: 1026
            })
        ),
        "{refused:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// The name in lowercase is written with the name, by whatever writes the name.
// ---------------------------------------------------------------------------------------------

fn wanted(url: &str, name: Option<&str>) -> NewDownload {
    NewDownload {
        url: url.to_owned(),
        wanted_name: name.map(str::to_owned),
        destination: "C:\\Downloads".to_owned(),
        requested_by: RequestedBy::Typed,
        referrer: None,
        conflict_policy: ConflictPolicy::Ask,
        expected_digest: None,
        size_cap: None,
        max_connections: None,
        priority: Priority::Normal,
        paused: false,
    }
}

/// The names on record, each with its second form, as the table holds them.
fn names_on_record(connection: &Connection) -> Vec<(String, String)> {
    let mut statement = connection
        .prepare("SELECT filename, name_folded FROM downloads ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn the_name_is_on_record_a_second_time_for_the_lists_whenever_it_is_written() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let inspect = raw(&path);
    let pair = |name: &str, form: &str| (name.to_owned(), form.to_owned());

    // When a download is added: with the name the user wants, or with none.
    let first = database
        .add_download(wanted("http://example.org/1", Some("Ünïcode ΣΑΣ.ZIP")))
        .await
        .unwrap();
    let second = database
        .add_download(wanted("http://example.org/2", None))
        .await
        .unwrap();
    assert_eq!(
        names_on_record(&inspect),
        [pair("Ünïcode ΣΑΣ.ZIP", "ünïcode σασ.zip"), pair("", "")]
    );

    // When the file gets its name.
    let named = DownloadPatch::new().file_name("Setup (1).EXE", "Setup.EXE");
    assert!(
        database
            .update_download(second, named, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(
        names_on_record(&inspect)[1],
        pair("Setup (1).EXE", "setup (1).exe")
    );

    // A write that does not name the file leaves both as they are.
    let other = DownloadPatch::new().status(DownloadState::Paused);
    assert!(
        database
            .update_download(first, other, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(
        names_on_record(&inspect)[0],
        pair("Ünïcode ΣΑΣ.ZIP", "ünïcode σασ.zip")
    );

    // And the lists find and sort by it. The word as it is typed in small letters ends in the
    // sigma of the end of a word; the name in capitals is found by it, and by the capitals.
    for text in ["ÜNÏCODE σας", "ünïcode ΣΑΣ", "σας.zip", "ΑΣ"] {
        let query = ListQuery {
            text: Some(text.to_owned()),
            ..newest_first(10)
        };
        let window = listed_every_way(&database, &query).await;
        assert_eq!(
            window.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [first],
            "{text}"
        );
    }
    let by_name = ListQuery {
        sort: ListSort::Name,
        order: ListOrder::Ascending,
        ..newest_first(10)
    };
    let window = listed_every_way(&database, &by_name).await;
    assert_eq!(names(&window), ["Setup (1).EXE", "Ünïcode ΣΑΣ.ZIP"]);
}

#[test]
fn the_form_of_a_part_of_a_text_is_a_part_of_the_form_of_the_text() {
    // What a search needs of the form, and what plain lowercase does not give: the sigma of
    // `ΟΔΟΣ` is the one of the end of a word when nothing follows it, and the one inside a word
    // when the ending of a file name does.
    assert_eq!(
        ("ΟΔΟΣ".to_lowercase(), "ΟΔΟΣ.txt".to_lowercase()),
        ("οδος".to_owned(), "οδοσ.txt".to_owned())
    );
    assert!(!"ΟΔΟΣ.txt".to_lowercase().contains(&"ΟΔΟΣ".to_lowercase()));
    assert!(downloads::folded("ΟΔΟΣ.txt").contains(&downloads::folded("ΟΔΟΣ")));
    assert!(downloads::folded("ΟΔΟΣ.txt").contains(&downloads::folded("οδος")));
    assert!(downloads::folded("οδος.txt").contains(&downloads::folded("ΟΔΟΣ")));

    let parts = (
        text_of(LETTERS_AND_NUL, 0..5),
        text_of(LETTERS_AND_NUL, 0..5),
        text_of(LETTERS_AND_NUL, 0..5),
    );
    let mut runner = TestRunner::new(without_files(256));
    let outcome = runner.run(&parts, |(before, part, after)| {
        let whole = format!("{before}{part}{after}");
        prop_assert_eq!(
            downloads::folded(&whole),
            format!(
                "{}{}{}",
                downloads::folded(&before),
                downloads::folded(&part),
                downloads::folded(&after)
            )
        );
        // And it is the lowercase form, but for the one letter.
        prop_assert_eq!(downloads::folded(&whole), in_one_case(&whole));
        Ok(())
    });
    outcome.unwrap();
}

#[test]
fn a_form_longer_than_its_column_is_cut_at_the_end_of_a_character() {
    let limit = crate::text_limit("name_folded").unwrap();
    assert_eq!(limit, 2 * crate::text_limit("filename").unwrap());

    // The longest name there can be, of the character that grows most in lowercase: two bytes
    // become three. It fits.
    let longest = "Ⱥ".repeat(127);
    assert_eq!((longest.len(), "Ⱥ".to_lowercase().len()), (254, 3));
    assert_eq!(folded_name(&longest).len(), 381);
    assert_eq!(folded_name(&longest), "ⱥ".repeat(127));

    // Nothing that is written is longer than the column, whatever the name: a form that would
    // be is cut, and not in the middle of a character.
    let beyond = "Ⱥ".repeat(200);
    let cut = folded_name(&beyond);
    assert_eq!(cut, "ⱥ".repeat(170));
    assert_eq!(cut.len(), limit);
    let odd = format!("a{}", "Ⱥ".repeat(200));
    let cut = folded_name(&odd);
    assert_eq!(cut, format!("a{}", "ⱥ".repeat(169)));
    assert_eq!(cut.len(), limit - 2);
}

// ---------------------------------------------------------------------------------------------
// Property tests.
// ---------------------------------------------------------------------------------------------

/// Few letters, so that names and addresses are often alike or hold each other: letters in both
/// cases, of English and of other alphabets, one that grows in lowercase, one of four bytes, and
/// the three characters that mean something to `LIKE`.
const LETTERS: &[char] = &[
    'a', 'A', 'b', 'B', 'ä', 'Ä', 'σ', 'Σ', 'ς', 'İ', 'ß', '%', '_', '\\', '.', ' ', '🙂',
];
/// The same, and the character that ends a text for some functions of SQLite.
const LETTERS_AND_NUL: &[char] = &[
    'a', 'A', 'b', 'B', 'ä', 'Ä', 'σ', 'Σ', 'ς', 'İ', 'ß', '%', '_', '\\', '.', ' ', '🙂', '\0',
];

fn text_of(letters: &'static [char], lengths: std::ops::Range<usize>) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(letters), lengths)
        .prop_map(|letters| letters.into_iter().collect())
}

fn any_download() -> impl Strategy<Value = Given> {
    (
        text_of(LETTERS_AND_NUL, 0..6),
        // An address holds no NUL character: it is one that was parsed.
        text_of(LETTERS, 0..6),
        prop::sample::select(DownloadState::ALL),
        prop::option::of(0_u64..4),
        0_i64..4,
        prop::option::of(0_i64..3),
    )
        .prop_map(|(name, tail, state, size, added, completed)| Given {
            name,
            address: format!("http://h/{tail}"),
            state,
            size,
            added,
            completed,
        })
}

fn any_query() -> impl Strategy<Value = ListQuery> {
    (
        prop::option::of(prop::collection::vec(
            prop::sample::select(DownloadState::ALL),
            0..4,
        )),
        prop::option::of(text_of(LETTERS_AND_NUL, 0..4)),
        prop::sample::select(ListSort::ALL),
        prop_oneof![Just(ListOrder::Ascending), Just(ListOrder::Descending)],
        0_u64..30,
        0_u32..12,
    )
        .prop_map(|(states, text, sort, order, offset, length)| ListQuery {
            states,
            text,
            sort,
            order,
            offset,
            length,
        })
}

fn one_thread() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().build().unwrap()
}

/// So many cases, and no file written beside the sources when one fails: the failure is printed.
fn without_files(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    }
}

#[test]
fn every_window_is_the_one_a_plain_filter_sort_and_cut_gives() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let fill = raw(&path);
    let runtime = one_thread();

    let cases = (
        prop::collection::vec(any_download(), 0..24),
        prop::collection::vec(any_query(), 1..8),
    );
    let mut runner = TestRunner::new(without_files(200));
    let outcome = runner.run(&cases, |(given, queries)| {
        put(&fill, &given);
        runtime.block_on(async {
            let all = database.downloads().await.unwrap();
            assert_eq!(all.len(), given.len());
            for query in &queries {
                let window = listed_every_way(&database, query).await;
                assert_eq!(window, expected(&all, query), "{query:?}");
            }
        });
        Ok(())
    });
    outcome.unwrap();
}

/// What a caller of the crate can do to the values a list reads.
#[derive(Debug, Clone)]
enum Written {
    Added(Option<String>),
    Named(usize, String),
    State(usize, DownloadState),
    Sized(usize, Option<u64>),
    Completed(usize, Option<i64>),
}

fn any_write() -> impl Strategy<Value = Written> {
    let which = 0_usize..6;
    prop_oneof![
        prop::option::of(text_of(LETTERS, 0..6)).prop_map(Written::Added),
        (which.clone(), text_of(LETTERS, 0..6)).prop_map(|(which, name)| Written::Named(which, name)),
        (which.clone(), prop::sample::select(DownloadState::ALL))
            .prop_map(|(which, state)| Written::State(which, state)),
        (which.clone(), prop::option::of(0_u64..4)).prop_map(|(which, size)| Written::Sized(which, size)),
        (which, prop::option::of(0_i64..3)).prop_map(|(which, moment)| Written::Completed(which, moment)),
    ]
}

#[test]
fn lists_follow_every_write_that_goes_through_the_crate() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let inspect = raw(&path);
    let runtime = one_thread();

    let cases = (
        prop::collection::vec(any_write(), 1..12),
        prop::collection::vec(any_query(), 1..6),
    );
    let mut runner = TestRunner::new(without_files(48));
    let outcome = runner.run(&cases, |(writes, queries)| {
        inspect.execute("DELETE FROM downloads", []).unwrap();
        runtime.block_on(async {
            let mut ids: Vec<i64> = Vec::new();
            for (index, write) in writes.iter().enumerate() {
                let patch = match write {
                    Written::Added(name) => {
                        let address = format!("http://h/{index}");
                        let id = database
                            .add_download(wanted(&address, name.as_deref()))
                            .await
                            .unwrap();
                        ids.push(id);
                        continue;
                    }
                    Written::Named(_, name) => DownloadPatch::new().file_name(name, name),
                    Written::State(_, state) => DownloadPatch::new().status(*state),
                    Written::Sized(_, size) => DownloadPatch::new().total_size(*size).unwrap(),
                    Written::Completed(_, moment) => DownloadPatch::new().completed_at(*moment),
                };
                let (Written::Named(which, _)
                | Written::State(which, _)
                | Written::Sized(which, _)
                | Written::Completed(which, _)) = write
                else {
                    unreachable!("an added download was dealt with above");
                };
                if let Some(id) = ids.get(*which) {
                    assert!(
                        database
                            .update_download(*id, patch, Durability::Normal)
                            .await
                            .unwrap()
                    );
                }
            }

            // The second form on record is the one of the name on record.
            for (name, form) in names_on_record(&inspect) {
                assert_eq!(form, in_one_case(&name), "{name:?}");
            }
            let all = database.downloads().await.unwrap();
            assert_eq!(all.len(), ids.len());
            for query in &queries {
                let window = listed_every_way(&database, query).await;
                assert_eq!(window, expected(&all, query), "{query:?}");
            }
        });
        Ok(())
    });
    outcome.unwrap();
}

// ---------------------------------------------------------------------------------------------
// What the statements are answered from.
// ---------------------------------------------------------------------------------------------

/// How SQLite says it will answer a statement, a line for each step.
fn plan(connection: &Connection, statement: &Statement) -> Vec<String> {
    let mut explained = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {}", statement.sql))
        .unwrap();
    explained
        .query_map(params_from_iter(statement.values.iter()), |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

const SOME_STATES: [&[DownloadState]; 3] = [
    &[DownloadState::Completed],
    &[
        DownloadState::Connecting,
        DownloadState::Downloading,
        DownloadState::WaitingRetry,
        DownloadState::Verifying,
        DownloadState::Processing,
    ],
    &[
        DownloadState::Failed,
        DownloadState::NeedsAttention,
        DownloadState::Completed,
    ],
];

const ORDERS: [ListOrder; 2] = [ListOrder::Ascending, ListOrder::Descending];

fn index_of(sort: ListSort) -> &'static str {
    match sort {
        ListSort::Added => "idx_downloads_created",
        ListSort::Name => "idx_downloads_name",
        ListSort::Size => "idx_downloads_size",
        ListSort::State => "idx_downloads_status",
        ListSort::Completed => "idx_downloads_completed",
    }
}

#[test]
fn a_list_is_walked_in_the_index_of_its_key_and_nothing_is_sorted() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);

    for sort in ListSort::ALL {
        for order in ORDERS {
            let query = ListQuery {
                sort: *sort,
                order,
                offset: 1_000,
                ..newest_first(LIST_WINDOW_LIMIT)
            };
            let index = index_of(*sort);

            // Every state: the index is read from one end.
            let steps = plan(&connection, &lists::walk_statement(&query, None));
            assert_eq!(
                steps,
                [format!("SCAN downloads USING INDEX {index}")],
                "{sort:?} {order:?}"
            );

            for states in SOME_STATES {
                let steps = plan(&connection, &lists::walk_statement(&query, Some(states)));
                // The states are looked up in their own index, which is in their order; in
                // every other index they are a value of each entry, read on the way.
                let expected = if *sort == ListSort::State {
                    format!("SEARCH downloads USING INDEX {index} (status=?)")
                } else {
                    format!("SCAN downloads USING INDEX {index}")
                };
                assert_eq!(steps, [expected], "{sort:?} {order:?} {states:?}");
            }
        }
    }
}

#[test]
fn downloads_are_counted_in_an_index_and_gathered_through_the_states_or_from_the_table() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);

    // Counting reads no record.
    let steps = plan(&connection, &lists::count_statement(None));
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert!(
        steps[0].starts_with("SCAN downloads USING COVERING INDEX "),
        "{steps:?}"
    );
    for states in SOME_STATES {
        let steps = plan(&connection, &lists::count_statement(Some(states)));
        assert_eq!(
            steps,
            ["SEARCH downloads USING COVERING INDEX idx_downloads_status (status=?)"],
            "{states:?}"
        );
    }

    for sort in ListSort::ALL {
        for order in ORDERS {
            let query = ListQuery {
                sort: *sort,
                order,
                ..newest_first(LIST_WINDOW_LIMIT)
            };
            // From the table: all of it from end to end, then a sort. With a text, with
            // states, with both.
            let from_the_table = ["SCAN downloads", "USE TEMP B-TREE FOR ORDER BY"];
            for (states, text) in [
                (None, Some("text")),
                (Some(SOME_STATES[0]), Some("text")),
                (Some(SOME_STATES[1]), None),
            ] {
                let steps = plan(&connection, &lists::gather_statement(&query, states, text, false));
                // The downloads of one state are in the order of the states as they lie in
                // the table, by their numbers.
                let in_order_already =
                    *sort == ListSort::State && states.is_some_and(|states| states.len() == 1);
                let expected: &[&str] = if in_order_already {
                    &from_the_table[..1]
                } else {
                    &from_the_table
                };
                assert_eq!(steps, expected, "{sort:?} {order:?} {states:?} {text:?}");
            }
            // There is no other way without states.
            let steps = plan(
                &connection,
                &lists::gather_statement(&query, None, Some("text"), true),
            );
            assert_eq!(steps, from_the_table, "{sort:?} {order:?}");

            // Through the states, with a text or without: the downloads of those states, then
            // a sort. The order of the states needs none, and without a text it needs no record
            // either: the index of the states holds all of it.
            for text in [None, Some("text")] {
                for states in SOME_STATES {
                    let steps = plan(
                        &connection,
                        &lists::gather_statement(&query, Some(states), text, true),
                    );
                    let found = "SEARCH downloads USING INDEX idx_downloads_status (status=?)";
                    let found_in_the_index_alone =
                        "SEARCH downloads USING COVERING INDEX idx_downloads_status (status=?)";
                    let expected: &[&str] = match (*sort, text) {
                        (ListSort::State, None) => &[found_in_the_index_alone],
                        (ListSort::State, Some(_)) => &[found],
                        _ => &[found, "USE TEMP B-TREE FOR ORDER BY"],
                    };
                    assert_eq!(steps, expected, "{sort:?} {order:?} {states:?} {text:?}");
                }
            }
        }
    }
}

#[test]
fn a_window_is_asked_for_from_the_end_of_the_list_that_is_nearer_to_it() {
    let window = |offset: u64, length: u32| ListQuery {
        sort: ListSort::Name,
        order: ListOrder::Ascending,
        offset,
        ..newest_first(length)
    };
    let turned = |offset: u64, length: u32| {
        (
            ListQuery {
                order: ListOrder::Descending,
                ..window(offset, length)
            },
            true,
        )
    };
    let as_asked = |offset: u64, length: u32| (window(offset, length), false);

    // A thousand downloads. In the first half of the list a window is read as it was asked for.
    assert_eq!(
        lists::from_the_nearer_end(&window(0, 100), 1_000),
        as_asked(0, 100)
    );
    assert_eq!(
        lists::from_the_nearer_end(&window(300, 100), 1_000),
        as_asked(300, 100)
    );
    // In the middle, as many lie in front of it as behind it.
    assert_eq!(
        lists::from_the_nearer_end(&window(450, 100), 1_000),
        as_asked(450, 100)
    );
    // Beyond the middle it is read from behind: what lay behind it lies in front of it now.
    assert_eq!(
        lists::from_the_nearer_end(&window(451, 100), 1_000),
        turned(449, 100)
    );
    assert_eq!(
        lists::from_the_nearer_end(&window(900, 100), 1_000),
        turned(0, 100)
    );
    // A window that reaches beyond the end has the rows there are, and nothing behind it.
    assert_eq!(
        lists::from_the_nearer_end(&window(950, 100), 1_000),
        turned(0, 50)
    );
    assert_eq!(lists::from_the_nearer_end(&window(999, 500), 1_000), turned(0, 1));
    // A window that holds the whole list is read as it was asked for.
    assert_eq!(lists::from_the_nearer_end(&window(0, 500), 300), as_asked(0, 500));
    // One beyond the end holds nothing, from whichever end.
    assert_eq!(lists::from_the_nearer_end(&window(2_000, 100), 1_000).0.length, 0);
    assert_eq!(
        lists::from_the_nearer_end(&window(u64::MAX, 100), 1_000).0.length,
        0
    );
    assert_eq!(lists::from_the_nearer_end(&window(0, 100), 0), as_asked(0, 100));
}

// ---------------------------------------------------------------------------------------------
// What a window costs, counted in the steps SQLite takes: the same on every machine.
// ---------------------------------------------------------------------------------------------

/// A small generator of numbers that gives the same ones on every run and every system
/// (SplitMix64).
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// A number below `bound`.
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn one_of<'item, T>(&mut self, items: &'item [T]) -> &'item T {
        &items[usize::try_from(self.below(items.len() as u64)).unwrap()]
    }
}

const WORDS: [&str; 24] = [
    "ubuntu",
    "debian",
    "fedora",
    "setup",
    "installer",
    "driver",
    "report",
    "holiday",
    "invoice",
    "lecture",
    "album",
    "backup",
    "archive",
    "movie",
    "trailer",
    "podcast",
    "dataset",
    "manual",
    "firmware",
    "update",
    "release",
    "nightly",
    "sample",
    "Übung",
];
const ENDINGS: [&str; 12] = [
    "iso", "zip", "exe", "pdf", "mp4", "mp3", "7z", "msi", "tar.gz", "mkv", "flac", "docx",
];
const HOSTS: [&str; 8] = [
    "releases.ubuntu.example",
    "cdimage.debian.example",
    "download.example.org",
    "cdn.example.net",
    "files.example.com",
    "mirror.example.edu",
    "dl.example.io",
    "static.example.co.uk",
];
const AT_WORK: [DownloadState; 5] = [
    DownloadState::Connecting,
    DownloadState::Downloading,
    DownloadState::WaitingRetry,
    DownloadState::Verifying,
    DownloadState::NeedsAttention,
];

/// A history as a long one is: nearly all of it complete, some of it failed, paused, stopped or
/// waiting, and a few downloads at work. A minute lies between two downloads.
fn history(count: usize, seed: u64) -> Vec<Given> {
    let mut numbers = Numbers(seed);
    let first_moment = 1_796_556_000_000 - i64::try_from(count).unwrap() * 60_000;
    (0..count)
        .map(|index| {
            let state = match numbers.below(1_000) {
                0..950 => DownloadState::Completed,
                950..975 => DownloadState::Failed,
                975..985 => DownloadState::Paused,
                985..992 => DownloadState::Stopped,
                992..997 => DownloadState::Queued,
                _ => *numbers.one_of(&AT_WORK),
            };
            let word = numbers.one_of(&WORDS);
            let mut name = format!("{word}-{}.{}", numbers.below(5_000) + 1, numbers.one_of(&ENDINGS));
            if numbers.below(10) < 3 {
                name = name.to_uppercase();
            }
            let address = format!(
                "https://{}/pub/{}/{}/{name}?token={:024x}",
                numbers.one_of(&HOSTS),
                numbers.one_of(&WORDS),
                numbers.below(1_000_000),
                u128::from(numbers.next()) << 32 | u128::from(numbers.next() >> 32)
            );
            let added =
                first_moment + i64::try_from(index).unwrap() * 60_000 + numbers.below(60_000).cast_signed();
            // The size of three in a hundred is not known.
            let size = (numbers.below(100) >= 3).then(|| numbers.below(10_000_000_000) + 1);
            let completed = (state == DownloadState::Completed)
                .then(|| added + 1_000 + numbers.below(3_600_000).cast_signed());
            Given {
                name,
                address,
                state,
                size,
                added,
                completed,
            }
        })
        .collect()
}

/// What running a statement to its end cost: the rows it gave, the steps of SQLite's machine,
/// how often it sorted, and how many steps it took from one entry to the next while it read an
/// index, or the table, from one end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cost {
    rows: usize,
    steps: i32,
    sorts: i32,
    entries_passed: i32,
}

fn cost(connection: &Connection, statement: &Statement) -> Cost {
    let mut prepared = connection.prepare(&statement.sql).unwrap();
    let rows = {
        let mut found = prepared.query(params_from_iter(statement.values.iter())).unwrap();
        let mut rows = 0;
        while found.next().unwrap().is_some() {
            rows += 1;
        }
        rows
    };
    Cost {
        rows,
        steps: prepared.get_status(StatementStatus::VmStep),
        sorts: prepared.get_status(StatementStatus::Sort),
        entries_passed: prepared.get_status(StatementStatus::FullscanStep),
    }
}

/// Two histories of the same kind, one ten times as long as the other.
fn a_short_and_a_long_history() -> (
    (test_support::TempDir, Connection),
    (test_support::TempDir, Connection),
) {
    let filled = |count: usize| {
        let (folder, path) = scratch_database();
        Database::open(&path).unwrap().close();
        let connection = raw(&path);
        put(&connection, &history(count, 7));
        (folder, connection)
    };
    (filled(2_000), filled(20_000))
}

#[test]
fn a_window_costs_the_same_in_a_long_history_as_in_a_short_one() {
    let ((_small_folder, small), (_large_folder, large)) = a_short_and_a_long_history();

    for sort in ListSort::ALL {
        for order in ORDERS {
            let first = ListQuery {
                sort: *sort,
                order,
                ..newest_first(LIST_WINDOW_LIMIT)
            };

            // The first window of everything: 500 entries of the index are read, from the
            // first to the last of them, however many follow.
            let (short, long) = (
                cost(&small, &lists::walk_statement(&first, None)),
                cost(&large, &lists::walk_statement(&first, None)),
            );
            assert_eq!((short.rows, long.rows), (500, 500));
            assert_eq!((short.sorts, long.sorts), (0, 0));
            assert_eq!(
                (short.entries_passed, long.entries_passed),
                (499, 499),
                "{sort:?} {order:?}"
            );
            assert_eq!(long.steps, short.steps, "{sort:?} {order:?}");

            // A window far into the list: the 15,000 downloads in front of it are passed in
            // the index, a few steps for each, and nothing is sorted for them.
            let far = ListQuery {
                offset: 15_000,
                ..first.clone()
            };
            let near = cost(&large, &lists::walk_statement(&first, None));
            let deep = cost(&large, &lists::walk_statement(&far, None));
            assert_eq!((deep.rows, deep.sorts), (500, 0));
            assert_eq!(deep.entries_passed, 15_499, "{sort:?} {order:?}");
            let for_each_passed = f64::from(deep.steps - near.steps) / 15_000.0;
            assert!(
                (0.0..=4.0).contains(&for_each_passed),
                "{sort:?} {order:?}: {for_each_passed} steps for each download in front of the window"
            );
        }
    }
}

#[test]
fn a_list_of_some_states_passes_the_others_in_the_index_and_at_worst_all_of_them() {
    let ((_small_folder, small), (_large_folder, large)) = a_short_and_a_long_history();
    let completed = SOME_STATES[0];
    let count = |connection: &Connection, condition: &str| -> i32 {
        connection
            .query_row(
                &format!("SELECT count(*) FROM downloads WHERE {condition}"),
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let not_completed = count(&large, "status <> 'completed'");
    assert_eq!(count(&large, "status = 'completed'") + not_completed, 20_000);
    assert!((800..1_200).contains(&not_completed), "{not_completed}");

    for order in ORDERS {
        // Where the downloads of the state lie all through the index, as nearly all downloads
        // of a history are complete, whenever they were added and whatever their names and
        // sizes: the first window passes the few others that lie between its rows. Ten times
        // the history, and not a tenth more steps.
        for sort in [ListSort::Added, ListSort::Name, ListSort::Size, ListSort::State] {
            let first = ListQuery {
                sort,
                order,
                ..newest_first(LIST_WINDOW_LIMIT)
            };
            let (short, long) = (
                cost(&small, &lists::walk_statement(&first, Some(completed))),
                cost(&large, &lists::walk_statement(&first, Some(completed))),
            );
            assert_eq!((short.rows, long.rows), (500, 500));
            assert_eq!((short.sorts, long.sorts), (0, 0));
            assert!(
                long.steps <= short.steps + short.steps / 10,
                "{sort:?} {order:?}: {short:?} against {long:?}"
            );
            assert!(long.entries_passed < 600, "{sort:?} {order:?}: {long:?}");
        }
    }

    // The worst there is: every download of another state lies in front of the first of this
    // one. By the moment of completion, the downloads that are not complete come first; the
    // list of the complete ones passes all of them, once, in the index, and sorts nothing.
    let by_completion = |order: ListOrder| ListQuery {
        sort: ListSort::Completed,
        order,
        ..newest_first(LIST_WINDOW_LIMIT)
    };
    let worst = cost(
        &large,
        &lists::walk_statement(&by_completion(ListOrder::Ascending), Some(completed)),
    );
    assert_eq!((worst.rows, worst.sorts), (500, 0));
    assert_eq!(worst.entries_passed, not_completed + 499);
    // Read from the other end, none lies in front.
    let best = cost(
        &large,
        &lists::walk_statement(&by_completion(ListOrder::Descending), Some(completed)),
    );
    assert_eq!((best.rows, best.sorts, best.entries_passed), (500, 0, 499));
}

// ---------------------------------------------------------------------------------------------
// A list is read on the connection that cannot write, while a write is open.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_list_is_read_while_a_write_is_open_and_shows_what_was_on_record_before_it() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    database
        .add_download(wanted("http://example.org/first", Some("first.bin")))
        .await
        .unwrap();

    let (inside_transaction, entered) = oneshot::channel::<()>();
    let (release, wait_for_release) = mpsc::channel::<()>();
    let write = database.writer.call(move |connection| {
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO downloads (url, filename, name_folded, destination, status, created_at, updated_at, url_hash)
             VALUES ('http://example.org/second', 'second.bin', 'second.bin', 'C:\\Downloads', 'queued', 1, 1, 0)",
            [],
        )?;
        inside_transaction.send(()).unwrap();
        wait_for_release.recv().unwrap();
        transaction.commit()?;
        Ok(())
    });
    let list_while_writing = async {
        entered.await.unwrap();
        // The writer holds a download that is not on record yet. The list does not wait for
        // it and does not show it, by either way.
        let during = listed_every_way(&database, &newest_first(10)).await;
        assert_eq!((names(&during), during.matching), (vec!["first.bin"], 1));
        release.send(()).unwrap();
    };
    let (written, ()) = tokio::join!(write, list_while_writing);
    written.unwrap();

    let after = listed_every_way(&database, &newest_first(10)).await;
    assert_eq!(after.matching, 2);
}

// ---------------------------------------------------------------------------------------------
// 100,000 downloads (the engine's side of S12).
// ---------------------------------------------------------------------------------------------

const STATE_GROUPS: [(&str, &[DownloadState]); 7] = [
    ("completed", &[DownloadState::Completed]),
    (
        "at work",
        &[
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::WaitingRetry,
            DownloadState::Verifying,
            DownloadState::Processing,
        ],
    ),
    (
        "failed or waiting for the user",
        &[DownloadState::Failed, DownloadState::NeedsAttention],
    ),
    ("paused", &[DownloadState::Paused]),
    (
        "not completed",
        &[
            DownloadState::Queued,
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::WaitingRetry,
            DownloadState::NeedsAttention,
            DownloadState::Paused,
            DownloadState::Stopped,
            DownloadState::Verifying,
            DownloadState::Processing,
            DownloadState::Failed,
        ],
    ),
    ("queued", &[DownloadState::Queued]),
    ("stopped", &[DownloadState::Stopped]),
];

/// How often a list is read to be timed.
const TIMES: usize = 5;

/// The time of one list, in milliseconds: the middle one of several readings, and the longest.
async fn timed(database: &Database, query: &ListQuery, way: Way, readings: usize) -> (ListWindow, f64, f64) {
    let mut times = Vec::with_capacity(readings);
    let mut window = None;
    for _ in 0..readings {
        let started = Instant::now();
        let found = if way == Way::Chosen {
            database.list_downloads(query.clone()).await.unwrap()
        } else {
            listed(database, query, way).await
        };
        times.push(started.elapsed().as_secs_f64() * 1_000.0);
        window = Some(found);
    }
    times.sort_by(f64::total_cmp);
    (window.unwrap(), times[readings / 2], times[readings - 1])
}

/// Lists every combination of key, direction and states at the start, in the middle and at the
/// end, compares each window with the model, and prints what each took.
async fn time_the_windows(
    database: &Database,
    all: &[DownloadRow],
    label: &str,
    orders: &[ListOrder],
    readings: usize,
) {
    println!("--- {label}: sort, order, states, where, in front, matching, rows, middle ms, longest ms");
    let mut groups: Vec<(&str, Option<Vec<DownloadState>>)> = vec![("every state", None)];
    for (name, states) in &STATE_GROUPS[..5] {
        groups.push((name, Some(states.to_vec())));
    }
    let mut slowest: f64 = 0.0;
    for sort in ListSort::ALL {
        for order in orders {
            for (group, states) in &groups {
                let counting = ListQuery {
                    states: states.clone(),
                    sort: *sort,
                    order: *order,
                    ..newest_first(0)
                };
                let matching = expected(all, &counting).matching;
                let positions = [
                    ("start", 0),
                    ("middle", (matching / 2).saturating_sub(250)),
                    ("end", matching.saturating_sub(500)),
                ];
                for (position, offset) in positions {
                    let query = ListQuery {
                        offset,
                        length: LIST_WINDOW_LIMIT,
                        ..counting.clone()
                    };
                    let (window, middle, longest) = timed(database, &query, Way::Chosen, readings).await;
                    assert_eq!(window, expected(all, &query), "{query:?}");
                    slowest = slowest.max(middle);
                    println!(
                        "{label},{sort:?},{order:?},{group},{position},{offset},{matching},{},{middle:.2},{longest:.2}",
                        window.rows.len()
                    );
                }
            }
        }
    }
    println!(
        "--- {label}: the slowest of these lists took {slowest:.2} ms (the middle one of {readings} readings)"
    );
}

/// The first window of each group of states by each way there is, and the count alone.
async fn time_the_ways(database: &Database, all: &[DownloadRow], label: &str) {
    println!("--- {label}: states, matching, way, rows, middle ms, longest ms (the newest first)");
    for (group, states) in STATE_GROUPS {
        for (rows, length) in [("a window", LIST_WINDOW_LIMIT), ("the count alone", 0)] {
            let query = ListQuery {
                states: Some(states.to_vec()),
                ..newest_first(length)
            };
            let model = expected(all, &query);
            for way in [
                Way::Chosen,
                Way::Walked,
                Way::GatheredThroughTheStates,
                Way::GatheredFromTheTable,
            ] {
                let (window, middle, longest) = timed(database, &query, way, TIMES).await;
                assert_eq!(window, model, "{query:?} {way:?}");
                println!(
                    "{label},{group},{},{way:?},{rows},{middle:.2},{longest:.2}",
                    window.matching
                );
            }
        }
    }
}

/// A few texts, in every state and in three groups of states, by each way a text can be looked
/// for.
async fn time_the_texts(database: &Database, all: &[DownloadRow], label: &str) {
    println!("--- {label}: text, states, sort, way, matching, rows, middle ms, longest ms");
    let texts = [
        // In a few names.
        "holiday-12",
        // In the name or the address of many downloads.
        "example.org",
        // In every address.
        "HTTPS://",
        // In nothing.
        "no download has this",
        // Letters that are not those of English, in the other case.
        "üBUNG-4",
    ];
    let mut groups: Vec<(&str, Option<Vec<DownloadState>>)> = vec![("every state", None)];
    for (name, states) in &STATE_GROUPS[..5] {
        groups.push((name, Some(states.to_vec())));
    }
    for text in texts {
        for (group, states) in &groups {
            for sort in [ListSort::Added, ListSort::Name] {
                let query = ListQuery {
                    states: states.clone(),
                    text: Some(text.to_owned()),
                    sort,
                    order: ListOrder::Descending,
                    offset: 0,
                    length: LIST_WINDOW_LIMIT,
                };
                let model = expected(all, &query);
                let ways: &[Way] = if states.is_some() {
                    &[
                        Way::Chosen,
                        Way::GatheredThroughTheStates,
                        Way::GatheredFromTheTable,
                    ]
                } else {
                    &[Way::Chosen]
                };
                for way in ways {
                    let (window, middle, longest) = timed(database, &query, *way, TIMES).await;
                    assert_eq!(window, model, "{query:?} {way:?}");
                    println!(
                        "{label},{text},{group},{sort:?},{way:?},{},{},{middle:.2},{longest:.2}",
                        window.matching,
                        window.rows.len()
                    );
                }
            }
        }
    }
}

/// How many bytes the write-ahead log grows by for one download, from its adding to its
/// completion, written as the crate writes it and with nothing folded back into the database
/// meanwhile: it is added, connects, learns its name and its size, downloads through two
/// checkpoints, is verified and is complete. Four changes of state. The downloads are taken off
/// the record again.
fn log_bytes_for_the_life_of_a_download(path: &Path) -> u64 {
    let mut connection = raw(path);
    connection.pragma_update(None, "foreign_keys", "ON").unwrap();
    let _pages: i64 = connection
        .pragma_update_and_check(None, "wal_autocheckpoint", 0, |row| row.get(0))
        .unwrap();
    let log = PathBuf::from(format!("{}-wal", path.display()));
    let size = || std::fs::metadata(&log).map(|found| found.len()).unwrap_or(0);
    let on_record: i64 = connection
        .query_row("SELECT max(id) FROM downloads", [], |row| row.get(0))
        .unwrap();

    let lives: u64 = 300;
    let mut numbers = Numbers(4);
    let mut before = 0;
    // One life first, so that the log exists and has its header.
    for life in 0..=lives {
        if life == 1 {
            before = size();
        }
        let now = 1_796_556_000_000 + life.cast_signed() * 60_000;
        let name = format!("{}-{life}.iso", numbers.one_of(&WORDS));
        let address = format!("https://{}/pub/{life}/{name}?token=abc", numbers.one_of(&HOSTS));
        let bytes = numbers.below(10_000_000_000) + 3;
        let id = downloads::add(&mut connection, &[wanted(&address, None)], &[], None, now).unwrap()[0].id;
        let write = |connection: &mut Connection, patch: DownloadPatch| {
            let written =
                downloads::update(connection, &[(id, patch)], Durability::Normal, None, now).unwrap();
            assert!(written[0].is_some());
        };

        write(
            &mut connection,
            DownloadPatch::new().status(DownloadState::Connecting),
        );
        let established = DownloadPatch::new()
            .file_name(&name, &name)
            .total_size(Some(bytes))
            .unwrap()
            .validators(
                Some("\"5f3b-61a2c4e8f7d40\""),
                Some("Sat, 05 Dec 2026 10:00:00 GMT"),
            )
            .content_type(Some("application/x-iso9660-image"))
            .final_url(Some(&address))
            .part_path(Some(&format!("C:\\Downloads\\{name}.1a2b3c4d.dlmpart")))
            .range_support(RangeSupport::Yes)
            .identity(IdentityStrength::Strong)
            .clean_stop(false, None);
        write(&mut connection, established);
        write(
            &mut connection,
            DownloadPatch::new().status(DownloadState::Downloading),
        );
        for third in 1..=2 {
            let held = bytes / 3 * third;
            let part = SegmentRow {
                start: 0,
                end: bytes - 1,
                completed: held,
            };
            let checkpoint = DownloadPatch::new().durable(vec![part], held).unwrap();
            assert_eq!(
                downloads::checkpoint(&mut connection, &[(id, checkpoint)], now).unwrap(),
                1
            );
        }
        write(
            &mut connection,
            DownloadPatch::new().status(DownloadState::Verifying),
        );
        let completed = DownloadPatch::new()
            .status(DownloadState::Completed)
            .completed_at(Some(now + 30_000))
            .integrity(IntegrityLevel::HashVerified)
            .actual_digest(Some(&format!("sha-256:{}", "ab".repeat(32))))
            .part_path(None)
            .clean_stop(true, None)
            .durable(Vec::new(), bytes)
            .unwrap();
        write(&mut connection, completed);
    }
    let for_each = (size() - before) / lives;

    connection
        .execute("DELETE FROM downloads WHERE id > ?1", [on_record])
        .unwrap();
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    for_each
}

/// Puts a history of `downloads` on record, lists it in every way and compares every window with
/// the model, and prints what each list took. With `without_the_state`, the same once more with
/// indexes that do not hold the state: what the state in them is for, and what it costs.
async fn list_a_history(downloads: usize, without_the_state: bool) {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    {
        let fill = raw(&path);
        let started = Instant::now();
        put(&fill, &history(downloads, 2026));
        println!(
            "--- {downloads} downloads put on record in {:.1} s",
            started.elapsed().as_secs_f64()
        );
    }

    let database = Database::open(&path).unwrap();
    let all = database.downloads().await.unwrap();
    assert_eq!(all.len(), downloads);
    let size = std::fs::metadata(&path).unwrap().len();
    println!(
        "--- {downloads}: the database is {size} bytes, {} for each download",
        size / downloads as u64
    );
    for state in DownloadState::ALL {
        let in_it = all.iter().filter(|row| row.status == *state).count();
        println!("--- {downloads}: {state}: {in_it}");
    }

    let label = format!("{downloads} as built");
    time_the_windows(&database, &all, &label, &ORDERS, TIMES).await;
    time_the_ways(&database, &all, &label).await;
    time_the_texts(&database, &all, &label).await;
    database.close();
    let as_built = log_bytes_for_the_life_of_a_download(&path);
    println!(
        "--- {label}: a download adds {as_built} bytes to the write-ahead log, from its adding to its completion"
    );
    if !without_the_state {
        return;
    }

    {
        let connection = raw(&path);
        connection
            .execute_batch(
                "DROP INDEX idx_downloads_created;
                 DROP INDEX idx_downloads_name;
                 DROP INDEX idx_downloads_size;
                 DROP INDEX idx_downloads_completed;
                 CREATE INDEX idx_downloads_created   ON downloads(created_at);
                 CREATE INDEX idx_downloads_name      ON downloads(name_folded);
                 CREATE INDEX idx_downloads_size      ON downloads(total_size);
                 CREATE INDEX idx_downloads_completed ON downloads(completed_at);
                 VACUUM;
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .unwrap();
    }
    let label = format!("{downloads} without the state in the indexes");
    let size = std::fs::metadata(&path).unwrap().len();
    println!("--- {label}: the database is {size} bytes");
    let database = Database::open(&path).unwrap();
    let again = database.downloads().await.unwrap();
    assert_eq!(again, all);
    // One direction and three readings: these lists are slow.
    time_the_windows(&database, &all, &label, &[ListOrder::Descending], 3).await;
    database.close();
    let without = log_bytes_for_the_life_of_a_download(&path);
    println!(
        "--- {label}: a download adds {without} bytes to the write-ahead log, from its adding to its completion"
    );
}

#[tokio::test]
#[ignore = "writes a database of 100,000 downloads and times lists of it; run it alone, with --release"]
async fn a_hundred_thousand_downloads_are_listed_as_the_model_lists_them() {
    // A long history as most will be, and the longest the design expects.
    list_a_history(10_000, false).await;
    list_a_history(100_000, true).await;
}

/// How often the counts are read to be timed.
const COUNT_TIMES: usize = 41;

/// The counts of a history of 100,000 downloads, compared with a plain count and timed: the
/// middle one of [`COUNT_TIMES`] readings and the longest, in milliseconds, through the crate
/// as the service asks for them; and beside them what one statement that groups the index of
/// the states takes on a connection of its own, which is the way this one was chosen over.
async fn count_a_history(label: &str, given: &[Given]) {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    {
        let fill = raw(&path);
        put(&fill, given);
        fill.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    }
    let database = Database::open(&path).unwrap();
    let look = raw(&path);
    let plain = plainly_counted(&look);

    let mut times = Vec::with_capacity(COUNT_TIMES);
    let mut counted = None;
    for _ in 0..COUNT_TIMES {
        let started = Instant::now();
        let found = database.count_downloads().await.unwrap();
        times.push(started.elapsed().as_secs_f64() * 1_000.0);
        counted = Some(found);
    }
    let counted = counted.unwrap();
    assert_eq!(counted, plain, "{label}");
    let (middle, longest) = middle_and_longest(times);

    let mut grouped = look
        .prepare("SELECT status, count(*) FROM downloads INDEXED BY idx_downloads_status GROUP BY status")
        .unwrap();
    let mut times = Vec::with_capacity(COUNT_TIMES);
    for _ in 0..COUNT_TIMES {
        let started = Instant::now();
        let rows = grouped.query_map([], |row| row.get::<_, i64>(1)).unwrap().count();
        times.push(started.elapsed().as_secs_f64() * 1_000.0);
        assert!(rows <= DownloadState::ALL.len());
    }
    let (grouped_middle, grouped_longest) = middle_and_longest(times);

    let in_the_states: Vec<String> = counted
        .of_each
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(state, count)| format!("{state} {count}"))
        .collect();
    println!(
        "--- counts, {label}: {} downloads ({}); as built {middle:.3} ms, longest {longest:.3} ms; \
         grouped in one statement {grouped_middle:.3} ms, longest {grouped_longest:.3} ms",
        counted.all,
        in_the_states.join(", ")
    );
    database.close();
}

#[tokio::test]
#[ignore = "writes three databases of 100,000 downloads and times the counts of each; run it alone, with --release"]
async fn the_states_of_a_hundred_thousand_downloads_are_counted() {
    const DOWNLOADS: usize = 100_000;
    // A long history as most will be: nearly all of it complete.
    count_a_history("a history as most are", &history(DOWNLOADS, 2026)).await;
    // The two ends of what this way of counting can meet: everything complete, which it
    // counts by pages; and everything in one other state, where it passes every entry.
    let all_in = |state: DownloadState| -> Vec<Given> {
        history(DOWNLOADS, 2026)
            .into_iter()
            .map(|download| Given { state, ..download })
            .collect()
    };
    count_a_history("every download complete", &all_in(DownloadState::Completed)).await;
    count_a_history("every download paused", &all_in(DownloadState::Paused)).await;
}

// ---------------------------------------------------------------------------------------------
// A long history at rest, with what happened to each download: what a start on it, the cut of
// the history and a snapshot take (docs/phase-5a-plan.md, section 9, the engine's side of S12).
// ---------------------------------------------------------------------------------------------

/// Names how many downloads the history below has, where that is not the hundred thousand of
/// the plan: a trial of the measurement takes fewer.
const HISTORY_DOWNLOADS: &str = "DLM_TESTS_HISTORY_DOWNLOADS";
/// Names the file the test below leaves a copy of its database as, closed in order and with
/// its whole history, for the script that measures the service on it
/// (`scripts\engine-measure-service.ps1`).
const HISTORY_KEPT_AS: &str = "DLM_TESTS_HISTORY_KEPT_AS";

/// The history of [`history`] as an engine leaves it that is not running: no download in it
/// waits for a place and none is at work, so that a service which starts on it takes nothing up
/// and asks no server anything. What waited is paused, and what was at work is stopped. The last
/// thing that happened in it happened at `now`.
fn a_history_at_rest(count: usize, now: i64) -> Vec<Given> {
    let mut given = history(count, 2026);
    let last = given
        .iter()
        .map(|download| download.completed.unwrap_or(download.added))
        .max()
        .unwrap_or(now);
    let later = now - last;
    for download in &mut given {
        download.state = match download.state {
            DownloadState::Queued => DownloadState::Paused,
            DownloadState::Connecting
            | DownloadState::Downloading
            | DownloadState::WaitingRetry
            | DownloadState::Verifying => DownloadState::Stopped,
            at_rest => at_rest,
        };
        download.added += later;
        download.completed = download.completed.map(|completed| completed + later);
    }
    given
}

/// Puts on record what happened to each download of `given` on its way to the state it is in,
/// as it is written for a download that goes that way: that it was added, every state it
/// entered, and what the check of a finished file came to. The entries of a download are a
/// second apart, and the last one of a complete download is at the moment of its completion.
/// With `noted`, the history of every download that entered a state holds that note as well,
/// written where a run writes one: with the first state the download enters.
/// Returns how many entries that is.
fn put_what_happened(connection: &mut Connection, given: &[Given], noted: Option<NoteKind>) -> usize {
    let transaction = connection.transaction().unwrap();
    let mut entries = 0;
    for (index, download) in given.iter().enumerate() {
        let id = i64::try_from(index).unwrap() + 1;
        let entered: &[DownloadState] = match download.state {
            DownloadState::Completed => &[
                DownloadState::Connecting,
                DownloadState::Downloading,
                DownloadState::Verifying,
                DownloadState::Completed,
            ],
            DownloadState::Failed => &[DownloadState::Connecting, DownloadState::Failed],
            DownloadState::Paused => &[
                DownloadState::Connecting,
                DownloadState::Downloading,
                DownloadState::Paused,
            ],
            DownloadState::NeedsAttention => &[DownloadState::Connecting, DownloadState::NeedsAttention],
            DownloadState::Stopped => &[DownloadState::Stopped],
            _ => &[],
        };
        events::insert(&transaction, Some(id), EventKind::Added, None, download.added).unwrap();
        entries += 1;
        for (step, state) in entered.iter().enumerate() {
            let mut at = download.added + 1_000 * (i64::try_from(step).unwrap() + 1);
            if *state == DownloadState::Completed {
                at = download.completed.unwrap_or(at);
            }
            if let Some(note) = noted.filter(|_| step == 0) {
                let noted = Occasion::Noted { note };
                let details = noted.details().unwrap();
                events::insert(&transaction, Some(id), noted.kind(), details.as_deref(), at).unwrap();
                entries += 1;
            }
            if *state == DownloadState::Verifying {
                // A file without a digest to compare it with is checked by its size, in the
                // write that begins the finishing of it.
                let checked = Occasion::Verified {
                    integrity: IntegrityLevel::SizeVerified,
                };
                let details = checked.details().unwrap();
                events::insert(&transaction, Some(id), checked.kind(), details.as_deref(), at).unwrap();
                entries += 1;
            }
            let change = StateChange {
                state: *state,
                error: (*state == DownloadState::Failed).then_some(ErrorCode::NetTimeout),
                attention: None,
            };
            let details = events::state_details(&change).unwrap();
            events::insert(&transaction, Some(id), EventKind::State, Some(&details), at).unwrap();
            entries += 1;
        }
    }
    transaction.commit().unwrap();
    entries
}

/// The middle one and the longest of some times.
fn middle_and_longest(mut times: Vec<f64>) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

/// What a start does with the database before anything is served, as the download service asks
/// for it (`service-host`, `Service::start_up`): the file is opened, and checked first where
/// the run before did not close it; the records of the run before are sorted; and the downloads
/// that wait for a place are read. Returns the database, and the three times in milliseconds.
async fn a_start_on(path: &Path) -> (Database, [f64; 3]) {
    let milliseconds = |since: Instant| since.elapsed().as_secs_f64() * 1_000.0;
    let started = Instant::now();
    let database = Database::open(path).unwrap();
    let opened = milliseconds(started);
    let started = Instant::now();
    let found = database.recover_downloads().await.unwrap();
    let sorted = milliseconds(started);
    let started = Instant::now();
    let waiting = database.queued_downloads().await.unwrap();
    let read = milliseconds(started);
    // The history is at rest: a start finds nothing to take up.
    assert!(found.interrupted.is_empty() && found.verifying.is_empty() && waiting.is_empty());
    (database, [opened, sorted, read])
}

fn print_the_starts(label: &str, starts: &[[f64; 3]]) {
    let part = |index: usize| middle_and_longest(starts.iter().map(|times| times[index]).collect());
    let (opened, opened_longest) = part(0);
    let (sorted, sorted_longest) = part(1);
    let (read, read_longest) = part(2);
    println!(
        "--- {label}, {} readings, the middle one and the longest in ms: opened in {opened:.1} ({opened_longest:.1}); \
         the records of the run before sorted in {sorted:.2} ({sorted_longest:.2}); the downloads that wait read in \
         {read:.2} ({read_longest:.2})",
        starts.len()
    );
}

#[tokio::test]
#[ignore = "writes a database of 100,000 downloads with their history, and times a start on it, the cut of the history and a snapshot; run it alone, with --release"]
async fn a_long_history_at_rest_is_opened_cut_and_copied() {
    let count: usize = std::env::var(HISTORY_DOWNLOADS).map_or(100_000, |text| {
        text.parse()
            .expect("DLM_TESTS_HISTORY_DOWNLOADS is a number of downloads")
    });
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
    let log_of = |path: &Path| PathBuf::from(format!("{}-wal", path.display()));
    let entries_on_record = |path: &Path| -> i64 {
        raw(path)
            .query_row("SELECT count(*) FROM events", [], |row| row.get(0))
            .unwrap()
    };

    let (folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let given = a_history_at_rest(count, now);
    let entries = {
        let mut fill = raw(&path);
        let started = Instant::now();
        put(&fill, &given);
        let entries = put_what_happened(&mut fill, &given, None);
        println!(
            "--- {count} downloads and {entries} entries of their history put on record in {:.1} s",
            started.elapsed().as_secs_f64()
        );
        entries
    };
    let size = std::fs::metadata(&path).unwrap().len();
    println!(
        "--- {count}: the database is {size} bytes with the whole history, {} for each download",
        size / count as u64
    );
    if let Some(kept) = std::env::var_os(HISTORY_KEPT_AS) {
        std::fs::copy(&path, PathBuf::from(kept)).unwrap();
        println!("--- {count}: a copy of it is kept for the measurement of the service");
    }

    // A start after a run that closed the database.
    let mut in_order = Vec::new();
    for _ in 0..TIMES {
        let (database, times) = a_start_on(&path).await;
        assert!(!database.opened().after_unclean_end);
        database.close();
        in_order.push(times);
    }
    print_the_starts(
        &format!("{count}: a start after a run that closed the database"),
        &in_order,
    );

    // A start after a run that did not: its log lies beside the database, and the file is
    // checked, every page of it, before it is used.
    let mut by_force = Vec::new();
    for reading in 0..3 {
        let left_behind = folder.path().join(format!("left-behind-{reading}.sqlite3"));
        {
            let writer = raw(&path);
            writer
                .execute(
                    "UPDATE downloads SET updated_at = updated_at + 1 WHERE id = 1",
                    [],
                )
                .unwrap();
            // The run "ends without warning": what is on the disk at this moment is all there is.
            std::fs::copy(&path, &left_behind).unwrap();
            std::fs::copy(log_of(&path), log_of(&left_behind)).unwrap();
        }
        let (database, times) = a_start_on(&left_behind).await;
        assert!(database.opened().after_unclean_end);
        assert_eq!(database.opened().moved_aside, None);
        database.close();
        std::fs::remove_file(&left_behind).unwrap();
        by_force.push(times);
    }
    print_the_starts(
        &format!("{count}: a start after a run that did not close it, with the check of every page"),
        &by_force,
    );

    // The lists of this history, read through the crate: what the script reads through the
    // service and the protocol is laid beside these.
    let database = Database::open(&path).unwrap();
    let all = database.downloads().await.unwrap();
    assert_eq!(all.len(), count);
    for state in DownloadState::ALL {
        let in_it = all.iter().filter(|row| row.status == *state).count();
        println!("--- {count}: {state}: {in_it}");
    }
    let label = format!("{count} at rest");
    time_the_windows(&database, &all, &label, &ORDERS, TIMES).await;
    time_the_texts(&database, &all, &label).await;

    // The cut of the history that a start makes, to what the engine keeps unless it is told
    // otherwise: thirty days, and ten thousand entries.
    let started = Instant::now();
    let cut = database.trim_events(EventRetention::default()).await.unwrap();
    let took = started.elapsed().as_secs_f64() * 1_000.0;
    println!(
        "--- {count}: the cut of the history took {took:.1} ms: {cut} of {entries} entries went, and {} stay",
        entries_on_record(&path)
    );
    let started = Instant::now();
    let again = database.trim_events(EventRetention::default()).await.unwrap();
    let took = started.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(again, 0);
    println!("--- {count}: a cut that finds nothing to cut took {took:.2} ms");

    // The snapshot that a start makes: SQLite copies the database, as it is after the cut, into
    // the folder beside it.
    let started = Instant::now();
    let snapshot = database.snapshot_if_due(SystemTime::now()).await.unwrap();
    let took = started.elapsed().as_secs_f64() * 1_000.0;
    let Snapshot::Made { bytes, .. } = snapshot else {
        panic!("no snapshot was made: {snapshot:?}");
    };
    println!("--- {count}: a snapshot took {took:.1} ms and is {bytes} bytes");
    database.close();
    println!(
        "--- {count}: the database is {} bytes after the cut, with the room of what went left in it",
        std::fs::metadata(&path).unwrap().len()
    );
}

/// What a note in the history of every download adds to the database. The history of
/// [`a_history_at_rest`] is put on record three times: as it is; with one note in the history
/// of every download, written where a run writes it, among the entries of that run; and as it
/// is, with the same notes written after everything else, as the runs of later days write
/// theirs. The databases are compared by their size, with nothing left in their logs.
#[tokio::test]
#[ignore = "writes three databases of 20,000 downloads with their history and compares their sizes; run it alone"]
async fn a_note_in_the_history_of_every_download_is_measured() {
    const DOWNLOADS: usize = 20_000;
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
    let given = a_history_at_rest(DOWNLOADS, now);
    // The note a run writes on a system that is set to search for a proxy by itself, which is
    // how Windows is set when it is installed: the one that is written most often.
    let note = NoteKind::ProxySearchNotFollowed;
    let written = |noted: Option<NoteKind>| -> (test_support::TempDir, PathBuf, usize) {
        let (folder, path) = scratch_database();
        Database::open(&path).unwrap().close();
        let mut fill = raw(&path);
        put(&fill, &given);
        let entries = put_what_happened(&mut fill, &given, noted);
        fill.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        (folder, path, entries)
    };
    let size_of = |path: &Path| std::fs::metadata(path).unwrap().len();

    let (_without_folder, without, entries) = written(None);
    let (_with_folder, with, entries_with) = written(Some(note));
    let notes = entries_with - entries;
    assert_eq!(notes, DOWNLOADS);
    let plain = size_of(&without);
    let in_their_runs = size_of(&with) - plain;

    let later = {
        let mut connection = raw(&without);
        let transaction = connection.transaction().unwrap();
        let noted = Occasion::Noted { note };
        let details = noted.details().unwrap();
        for index in 0..DOWNLOADS {
            let id = i64::try_from(index).unwrap() + 1;
            events::insert(&transaction, Some(id), noted.kind(), details.as_deref(), now).unwrap();
        }
        transaction.commit().unwrap();
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        size_of(&without) - plain
    };

    println!(
        "--- notes, {DOWNLOADS} downloads with {entries} entries of their history: the database is {plain} bytes, \
         {} for each download; with a note in the history of each, written in its run, {in_their_runs} bytes more, \
         {} for each note; with the same notes written later, {later} bytes more, {} for each note",
        plain / DOWNLOADS as u64,
        in_their_runs / notes as u64,
        later / notes as u64,
    );
}
