//! The plain-text format of the reviewed lists in `xtask/baselines`.
//!
//! ```text
//! # A comment.
//! [section]
//! key                       # an optional note
//! key = value, value        # an optional note
//! ```
//!
//! The format is deliberately small: the lists are meant to be read and edited by a person, and
//! every line carries the reason it is there.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub section: String,
    pub key: String,
    pub value: Option<String>,
    pub note: Option<String>,
}

impl Entry {
    /// The value split at commas, for entries that hold a list.
    pub fn values(&self) -> Vec<String> {
        self.value
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

pub fn read(path: &Path) -> Result<Vec<Entry>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    parse(&text).map_err(|problem| format!("{}: {problem}", path.display()))
}

pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    let mut section: Option<String> = None;
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            section = Some(name.trim().to_owned());
            continue;
        }
        let Some(section) = &section else {
            return Err(format!(
                "line {}: an entry appears before any [section]",
                index + 1
            ));
        };
        let (content, note) = split_note(line);
        let (key, value) = match content.split_once('=') {
            Some((key, value)) => (key.trim(), Some(value.trim().to_owned())),
            None => (content.trim(), None),
        };
        if key.is_empty() {
            return Err(format!("line {}: the entry has no name", index + 1));
        }
        entries.push(Entry {
            section: section.clone(),
            key: key.to_owned(),
            value,
            note,
        });
    }
    Ok(entries)
}

/// Splits `content   # note` into its two parts. A `#` only starts a note after white space, so
/// names that contain the character (for example an ordinal import, `library!#12`) stay whole.
fn split_note(line: &str) -> (&str, Option<String>) {
    let mut previous_was_space = false;
    for (position, character) in line.char_indices() {
        if character == '#' && previous_was_space {
            let note = line[position + 1..].trim();
            let note = (!note.is_empty()).then(|| note.to_owned());
            return (line[..position].trim_end(), note);
        }
        previous_was_space = character.is_whitespace();
    }
    (line, None)
}

/// The keys of one section, each with its entry.
pub fn section<'entries>(entries: &'entries [Entry], name: &str) -> BTreeMap<&'entries str, &'entries Entry> {
    entries
        .iter()
        .filter(|entry| entry.section == name)
        .map(|entry| (entry.key.as_str(), entry))
        .collect()
}

/// Renders sections in the same format, aligning the notes.
pub fn render(header: &str, sections: &[(&str, Vec<Entry>)]) -> String {
    let mut text = String::new();
    for line in header.lines() {
        let _ = writeln!(text, "# {line}");
    }
    for (name, entries) in sections {
        let _ = writeln!(text, "\n[{name}]");
        let width = entries
            .iter()
            .map(|entry| content_of(entry).len())
            .max()
            .unwrap_or(0);
        for entry in entries {
            let content = content_of(entry);
            match &entry.note {
                Some(note) => {
                    let _ = writeln!(text, "{content:<width$}  # {note}");
                }
                None => {
                    let _ = writeln!(text, "{content}");
                }
            }
        }
    }
    text
}

fn content_of(entry: &Entry) -> String {
    match &entry.value {
        Some(value) => format!("{} = {value}", entry.key),
        None => entry.key.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sections_values_and_notes() {
        let entries = parse(
            "# heading\n\n[crates]\nserde   # encoding\ntokio = rt, sync  # no networking\n\n[other]\nplain\n",
        )
        .unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].section, "crates");
        assert_eq!(entries[0].key, "serde");
        assert_eq!(entries[0].value, None);
        assert_eq!(entries[0].note.as_deref(), Some("encoding"));
        assert_eq!(entries[1].values(), ["rt", "sync"]);
        assert_eq!(entries[1].note.as_deref(), Some("no networking"));
        assert_eq!(entries[2].section, "other");
        assert_eq!(entries[2].note, None);
    }

    #[test]
    fn keeps_a_hash_that_is_part_of_a_name() {
        let entries = parse("[network]\nws2_32.dll!#115  # start-up\n").unwrap();
        assert_eq!(entries[0].key, "ws2_32.dll!#115");
        assert_eq!(entries[0].note.as_deref(), Some("start-up"));
    }

    #[test]
    fn refuses_an_entry_outside_a_section() {
        assert!(parse("orphan\n").is_err());
    }

    #[test]
    fn rendering_round_trips() {
        let original = parse("[a]\none = x, y  # why\ntwo\n\n[b]\nthree  # because\n").unwrap();
        let in_a: Vec<Entry> = original
            .iter()
            .filter(|entry| entry.section == "a")
            .cloned()
            .collect();
        let in_b: Vec<Entry> = original
            .iter()
            .filter(|entry| entry.section == "b")
            .cloned()
            .collect();
        let text = render("first line\nsecond line", &[("a", in_a), ("b", in_b)]);
        assert!(text.starts_with("# first line\n# second line\n"));
        assert_eq!(parse(&text).unwrap(), original);
    }
}
