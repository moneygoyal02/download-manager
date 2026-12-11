//! Lists of downloads: a window of the rows that match, in a chosen order, and the count of all
//! that match (docs/database.md, section 6). And the counts of the downloads by state, which
//! the groups beside a list show ([`counts`]).
//!
//! A list is asked for by the states a download may be in, a text its name or its address must
//! hold, what it is sorted by, and where the window lies. Two ways lead to a window, and both
//! give the same rows:
//!
//! - **Walking.** The index of the sort key is read in its order, from the end of the list that
//!   is nearer to the window. A download in the wrong state is passed in the index, without its
//!   record being read, and so is a download in front of the window. Nothing is sorted.
//! - **Gathering.** The numbers of all downloads that match are found first and put in the
//!   order of the list, and the rows of the window are read after that. This is the way of a
//!   list that is searched for a text, because a text can only be looked for in the records
//!   themselves; and of a group of states that holds few downloads of a long history, which
//!   are found through the index of the states sooner than by walking past everything else on
//!   record.
//!
//! Every statement is put together from fixed texts of this file. A state is a word of the
//! vocabulary and the text is a value of the statement: nothing from outside becomes SQL.

use ipc_protocol::DownloadState;
use rusqlite::types::Value;
use rusqlite::{Connection, Transaction, params_from_iter};

use crate::StorageError;
use crate::downloads::{self, DownloadRow};

/// The most rows one window holds (docs/phase-5a-plan.md, section 4.4).
pub const LIST_WINDOW_LIMIT: u32 = 500;

/// The longest text a list is searched for, in bytes. No name is longer than a quarter of it.
pub const LIST_TEXT_LIMIT: usize = 1024;

/// A group of states is gathered where the history holds at least so many downloads for each
/// one of the group, and walked where it holds fewer. Gathering reads the record of every
/// download of the group, and walking passes the downloads of the history in an index. Measured
/// with 100,000 downloads on record, a record costs what passing about 35 entries does, and a
/// walk passes between a few of them and all (docs/reports/data/phase-5a/lists-100k.md): at one
/// in a hundred, gathering was the shorter way wherever the window lay.
const GATHERED_IF_ONE_IN: u64 = 100;

/// What a list is sorted by. Downloads that are alike in it follow each other by their numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListSort {
    /// When the download was added.
    Added,
    /// The name of the file, a letter in either case being the same letter.
    Name,
    /// The size of the file. A size that is not known comes before every size that is.
    Size,
    /// The state, by its word in the order of the alphabet.
    State,
    /// When the download was completed. One that is not complete comes before every one that
    /// is.
    Completed,
}

impl ListSort {
    /// Every sort key, in the order of the enumeration.
    pub const ALL: &'static [Self] = &[Self::Added, Self::Name, Self::Size, Self::State, Self::Completed];

    /// The column a list of this key is ordered by.
    const fn column(self) -> &'static str {
        match self {
            Self::Added => "created_at",
            Self::Name => "name_folded",
            Self::Size => "total_size",
            Self::State => "status",
            Self::Completed => "completed_at",
        }
    }

    /// The index that holds the downloads in the order of this key. Each begins with the column
    /// of the key and the number of the download, and holds the state.
    const fn index(self) -> &'static str {
        match self {
            Self::Added => "idx_downloads_created",
            Self::Name => "idx_downloads_name",
            Self::Size => "idx_downloads_size",
            Self::State => INDEX_OF_THE_STATES,
            Self::Completed => "idx_downloads_completed",
        }
    }
}

/// The index of `status`, in which the downloads of one state lie together, by their numbers.
const INDEX_OF_THE_STATES: &str = "idx_downloads_status";

/// The direction of a list. A descending list is the ascending one read from its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListOrder {
    Ascending,
    Descending,
}

impl ListOrder {
    const fn keyword(self) -> &'static str {
        match self {
            Self::Ascending => "ASC",
            Self::Descending => "DESC",
        }
    }

    const fn reversed(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// Which downloads a list holds, in which order, and which of them are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery {
    /// The states a download may be in. `None`: any state. A list of no states holds nothing.
    pub states: Option<Vec<DownloadState>>,
    /// A text that the name of the file or the address must hold, of at most
    /// [`LIST_TEXT_LIMIT`] bytes. `None`, or a text of no characters: any download.
    ///
    /// In the name a letter matches in either case, in every alphabet. In the address the
    /// letters A to Z match in either case and every other character matches itself.
    pub text: Option<String>,
    pub sort: ListSort,
    pub order: ListOrder,
    /// How many of the downloads that match lie in front of the window.
    pub offset: u64,
    /// How many rows the window holds at the most, up to [`LIST_WINDOW_LIMIT`]. A window of no
    /// rows gives the count alone.
    pub length: u32,
}

/// How many downloads are on record in each state, and how many there are, at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateCounts {
    /// How many downloads there are.
    pub all: u64,
    /// How many of them are in each state: every state once, in the order of
    /// [`DownloadState::ALL`]. The numbers add up to `all`.
    pub of_each: Vec<(DownloadState, u64)>,
}

impl StateCounts {
    /// How many downloads are in `state`.
    pub fn of(&self, state: DownloadState) -> u64 {
        self.of_each
            .iter()
            .find(|(counted, _)| *counted == state)
            .map_or(0, |(_, count)| *count)
    }
}

/// A window of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListWindow {
    /// The rows of the window, in the order of the list. Fewer than were asked for where the
    /// list ends.
    pub rows: Vec<DownloadRow>,
    /// How many downloads match in all, at the moment the rows were read.
    pub matching: u64,
}

/// How a window is read, where there is more than one way. Whichever it is, the window is the
/// same: the tests ask for each and compare. Outside the tests there is the one way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// The way this file finds shortest.
    Chosen,
    /// By walking the index of the sort key. A list that is searched for a text cannot be read
    /// that way and is read as chosen.
    #[cfg(test)]
    Walked,
    /// By gathering the downloads of the states through the index of the states. Without
    /// states there is nothing to find them by, and the table is read.
    #[cfg(test)]
    GatheredThroughTheStates,
    /// By gathering from the table, read from end to end.
    #[cfg(test)]
    GatheredFromTheTable,
}

impl Way {
    /// Whether a group of states that holds few downloads of a long history is gathered.
    const fn gathers_the_few(self) -> bool {
        match self {
            Self::Chosen => true,
            #[cfg(test)]
            Self::Walked | Self::GatheredThroughTheStates | Self::GatheredFromTheTable => false,
        }
    }
}

/// A statement and the values it is run with.
#[derive(Debug, Default)]
pub(crate) struct Statement {
    pub(crate) sql: String,
    pub(crate) values: Vec<Value>,
}

impl Statement {
    /// Takes a value and gives the place it has in the statement.
    fn place(&mut self, value: Value) -> String {
        self.values.push(value);
        format!("?{}", self.values.len())
    }
}

/// `status IN (...)`, with each state as a value.
fn in_the_states(statement: &mut Statement, states: &[DownloadState]) -> String {
    let mut places = Vec::with_capacity(states.len());
    for state in states {
        places.push(statement.place(Value::Text(state.as_str().to_owned())));
    }
    format!("status IN ({})", places.join(", "))
}

/// A text as a pattern of `LIKE` that stands for the text itself, anywhere: the three characters
/// that mean something to `LIKE` are marked as meaning themselves.
fn anywhere(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

/// The condition that the name or the address holds `text`.
fn holds_the_text(statement: &mut Statement, text: &str) -> String {
    // The name is on record a second time in the form names are compared in, and is looked
    // through in that form.
    let in_the_name = statement.place(Value::Text(downloads::folded(text)));
    // `LIKE` takes the letters A to Z in either case and compares every other character as it
    // is. It reads a text up to a NUL character, so a text that holds one is looked for with
    // functions that read all of it, which costs a copy of each address.
    let in_the_address = if text.contains('\0') {
        let place = statement.place(Value::Text(text.to_ascii_lowercase()));
        format!("instr(lower(url), {place}) > 0")
    } else {
        let place = statement.place(Value::Text(anywhere(text)));
        format!("url LIKE {place} ESCAPE '\\'")
    };
    format!("(instr(name_folded, {in_the_name}) > 0 OR {in_the_address})")
}

fn in_the_order(query: &ListQuery) -> String {
    let direction = query.order.keyword();
    format!("ORDER BY {} {direction}, id {direction}", query.sort.column())
}

/// Counts the downloads in `states`, or all of them, in an index and without reading a record.
/// All of them are counted a page of the index at a time; those of some states, an entry at a
/// time.
pub(crate) fn count_statement(states: Option<&[DownloadState]>) -> Statement {
    let mut statement = Statement::default();
    statement.sql = match states {
        None => "SELECT count(*) FROM downloads".to_owned(),
        Some(states) => {
            let condition = in_the_states(&mut statement, states);
            format!("SELECT count(*) FROM downloads INDEXED BY {INDEX_OF_THE_STATES} WHERE {condition}")
        }
    };
    statement
}

/// Reads the window by walking the index of the sort key. `INDEXED BY` makes the statement fail
/// where it cannot be answered that way, instead of being answered in another.
pub(crate) fn walk_statement(query: &ListQuery, states: Option<&[DownloadState]>) -> Statement {
    let mut statement = Statement::default();
    let condition = match states {
        None => String::new(),
        Some(states) => format!(" WHERE {}", in_the_states(&mut statement, states)),
    };
    let length = statement.place(Value::Integer(i64::from(query.length)));
    let offset = statement.place(Value::Integer(i64::try_from(query.offset).unwrap_or(i64::MAX)));
    statement.sql = format!(
        "SELECT {columns} FROM downloads INDEXED BY {index}{condition} {order} LIMIT {length} OFFSET {offset}",
        columns = downloads::COLUMNS,
        index = query.sort.index(),
        order = in_the_order(query),
    );
    statement
}

/// Finds the numbers of all downloads that match, in the order of the list.
///
/// Through the states, they are found in the index of the states, which holds the downloads of
/// a state together and by their numbers, as the table does: only the records of those states
/// are read, in the order in which they lie. Otherwise the table is read from end to end.
/// Reading it in the order of another index would visit its pages in no order at all.
pub(crate) fn gather_statement(
    query: &ListQuery,
    states: Option<&[DownloadState]>,
    text: Option<&str>,
    through_the_states: bool,
) -> Statement {
    let mut statement = Statement::default();
    let mut conditions = Vec::with_capacity(2);
    let from = match states {
        Some(states) => {
            conditions.push(in_the_states(&mut statement, states));
            if through_the_states {
                format!("downloads INDEXED BY {INDEX_OF_THE_STATES}")
            } else {
                "downloads NOT INDEXED".to_owned()
            }
        }
        None => "downloads NOT INDEXED".to_owned(),
    };
    if let Some(text) = text {
        conditions.push(holds_the_text(&mut statement, text));
    }
    let condition = if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    };
    statement.sql = format!(
        "SELECT id FROM {from}{condition} {order}",
        order = in_the_order(query)
    );
    statement
}

/// The same window, asked for from the end of the list that is nearer to it, and whether that
/// is the other end: then the rows arrive in the opposite order. `matching` is how many
/// downloads the list holds.
///
/// A list is read up to its window, so a window in its second half is reached sooner from
/// behind. The window that is farthest from both ends lies in the middle.
pub(crate) fn from_the_nearer_end(query: &ListQuery, matching: u64) -> (ListQuery, bool) {
    // Where the window ends and begins among the downloads there are.
    let end = query.offset.saturating_add(u64::from(query.length)).min(matching);
    let start = query.offset.min(end);
    let behind = matching - end;
    if start <= behind {
        return (query.clone(), false);
    }
    let turned = ListQuery {
        order: query.order.reversed(),
        offset: behind,
        // The rows of the window that exist: no more than were asked for.
        length: u32::try_from(end - start).unwrap_or(query.length),
        ..query.clone()
    };
    (turned, true)
}

fn count(transaction: &Transaction<'_>, states: Option<&[DownloadState]>) -> Result<u64, StorageError> {
    let statement = count_statement(states);
    let mut prepared = transaction.prepare_cached(&statement.sql)?;
    let count: i64 = prepared.query_row(params_from_iter(statement.values), |row| row.get(0))?;
    Ok(u64::try_from(count).unwrap_or_default())
}

/// How many downloads are in `states`, or how many there are.
///
/// A group that holds most of a history is counted by what it leaves out: every download is in
/// one state, so the group holds all downloads but those of the other states, and those are
/// few. Counting the group itself would pass nearly every entry of the index.
fn counted(transaction: &Transaction<'_>, states: Option<&[DownloadState]>) -> Result<u64, StorageError> {
    let Some(states) = states.filter(|states| holds_most_of_a_history(states)) else {
        return count(transaction, states);
    };
    let others: Vec<DownloadState> = DownloadState::ALL
        .iter()
        .copied()
        .filter(|state| !states.contains(state))
        .collect();
    let all = count(transaction, None)?;
    let in_the_others = if others.is_empty() {
        0
    } else {
        count(transaction, Some(&others))?
    };
    Ok(all.saturating_sub(in_the_others))
}

/// How many downloads are in each state, and how many there are (docs/database.md, section 6).
///
/// No record is read. All downloads are counted a page of an index at a time, and those of
/// each state but one an entry at a time, in the index of the states, where the downloads of
/// a state lie together. The one is `completed`: nearly all of a long history is complete, so
/// it is what the others leave of all, as a group that holds it is counted for a list
/// ([`counted`]). That rests on every download being in one state of the vocabulary, which the
/// table holds its rows to.
///
/// One transaction of reading: the numbers are of one moment and add up, whatever is written
/// meanwhile.
pub(crate) fn counts(connection: &mut Connection) -> Result<StateCounts, StorageError> {
    let transaction = connection.transaction()?;
    let all = count(&transaction, None)?;
    let mut of_each = Vec::with_capacity(DownloadState::ALL.len());
    let mut in_the_others: u64 = 0;
    for state in DownloadState::ALL {
        let in_it = if holds_most_of_a_history(&[*state]) {
            // Said below, when the others are counted.
            0
        } else {
            count(&transaction, Some(&[*state]))?
        };
        in_the_others = in_the_others.saturating_add(in_it);
        of_each.push((*state, in_it));
    }
    for (state, in_it) in &mut of_each {
        if holds_most_of_a_history(&[*state]) {
            *in_it = all.saturating_sub(in_the_others);
        }
    }
    transaction.commit()?;
    Ok(StateCounts { all, of_each })
}

/// The highest number a download on record has: how long the history is, or was before some of
/// it was removed. Found at the end of the table, without counting.
fn highest_number(transaction: &Transaction<'_>) -> Result<u64, StorageError> {
    let mut prepared = transaction.prepare_cached("SELECT max(id) FROM downloads")?;
    let highest: Option<i64> = prepared.query_row([], |row| row.get(0))?;
    Ok(highest.and_then(|number| u64::try_from(number).ok()).unwrap_or(0))
}

/// The window of a list that holds `matching` downloads, walked to from the nearer end.
fn walked(
    transaction: &Transaction<'_>,
    query: &ListQuery,
    states: Option<&[DownloadState]>,
    matching: u64,
) -> Result<ListWindow, StorageError> {
    let (asked, turned) = from_the_nearer_end(query, matching);
    let statement = walk_statement(&asked, states);
    // The statements of a list are kept by the connection: the next window of the same list
    // is the same statement with other values.
    let mut prepared = transaction.prepare_cached(&statement.sql)?;
    let found = prepared.query_map(params_from_iter(statement.values), downloads::mapped)?;
    let mut rows = Vec::new();
    for row in found {
        rows.push(row??);
    }
    if turned {
        rows.reverse();
    }
    Ok(ListWindow { rows, matching })
}

fn gathered(
    transaction: &Transaction<'_>,
    query: &ListQuery,
    states: Option<&[DownloadState]>,
    text: Option<&str>,
    through_the_states: bool,
) -> Result<ListWindow, StorageError> {
    let statement = gather_statement(query, states, text, through_the_states);
    let mut prepared = transaction.prepare_cached(&statement.sql)?;
    let found = prepared.query_map(params_from_iter(statement.values), |row| row.get::<_, i64>(0))?;

    // Every number is counted, and the ones of the window are kept.
    let first = query.offset;
    let last = first.saturating_add(u64::from(query.length));
    let mut matching: u64 = 0;
    let mut in_the_window = Vec::new();
    for id in found {
        let id = id?;
        if (first..last).contains(&matching) {
            in_the_window.push(id);
        }
        matching += 1;
    }

    let mut rows = Vec::with_capacity(in_the_window.len());
    for id in in_the_window {
        // It is there: its number was read a moment ago, in this transaction.
        let row = downloads::row(transaction, id)?
            .ok_or(StorageError::Sqlite(rusqlite::Error::QueryReturnedNoRows))?;
        rows.push(row);
    }
    Ok(ListWindow { rows, matching })
}

/// The states of a query, each once.
fn each_once(states: &[DownloadState]) -> Vec<DownloadState> {
    let mut once = Vec::with_capacity(states.len());
    for state in states {
        if !once.contains(state) {
            once.push(*state);
        }
    }
    once
}

/// Whether a group of states holds most of a long history. It does if it holds the complete
/// downloads: nearly all of a history is complete, and where it is not yet, it is short. What
/// is done differently for such a group is done for the time it takes and gives the same
/// answer: its records are read from the table, from end to end, and not one by one through
/// the index of the states; and it is counted by what it leaves out.
fn holds_most_of_a_history(states: &[DownloadState]) -> bool {
    states.contains(&DownloadState::Completed)
}

/// The window `query` asks for.
///
/// # Errors
///
/// If the window is longer than [`LIST_WINDOW_LIMIT`], the text longer than
/// [`LIST_TEXT_LIMIT`], or the database cannot be read.
pub(crate) fn list(connection: &mut Connection, query: &ListQuery) -> Result<ListWindow, StorageError> {
    window(connection, query, Way::Chosen)
}

/// [`list`], read the way that is asked for.
pub(crate) fn window(
    connection: &mut Connection,
    query: &ListQuery,
    way: Way,
) -> Result<ListWindow, StorageError> {
    if query.length > LIST_WINDOW_LIMIT {
        return Err(StorageError::WindowTooLong {
            limit: LIST_WINDOW_LIMIT,
            length: query.length,
        });
    }
    let text = query.text.as_deref().filter(|text| !text.is_empty());
    if let Some(text) = text
        && text.len() > LIST_TEXT_LIMIT
    {
        return Err(StorageError::SearchTextTooLong {
            limit: LIST_TEXT_LIMIT,
            length: text.len(),
        });
    }
    let states = query.states.as_deref().map(each_once);
    // Every state there is: the same as any state, and read as that.
    let states = states
        .as_deref()
        .filter(|states| states.len() < DownloadState::ALL.len());
    if states.is_some_and(<[DownloadState]>::is_empty) {
        return Ok(ListWindow {
            rows: Vec::new(),
            matching: 0,
        });
    }

    // One transaction of reading: the count and the rows are of the same moment, whatever is
    // written meanwhile.
    let transaction = connection.transaction()?;
    let found = match (way, text) {
        #[cfg(test)]
        (Way::GatheredThroughTheStates, _) => gathered(&transaction, query, states, text, true)?,
        #[cfg(test)]
        (Way::GatheredFromTheTable, _) => gathered(&transaction, query, states, text, false)?,
        // A text is looked for in the records: of the states that are asked for, unless they
        // are most of the table.
        (_, Some(_)) => {
            let through_the_states = states.is_some_and(|states| !holds_most_of_a_history(states));
            gathered(&transaction, query, states, text, through_the_states)?
        }
        (_, None) => {
            let matching = counted(&transaction, states)?;
            if query.length == 0 || query.offset >= matching {
                // The window holds nothing: the count is all there is to say.
                ListWindow {
                    rows: Vec::new(),
                    matching,
                }
            } else if way.gathers_the_few()
                && states.is_some()
                && matching.saturating_mul(GATHERED_IF_ONE_IN) <= highest_number(&transaction)?
            {
                gathered(&transaction, query, states, None, true)?
            } else {
                walked(&transaction, query, states, matching)?
            }
        }
    };
    transaction.commit()?;
    Ok(found)
}
