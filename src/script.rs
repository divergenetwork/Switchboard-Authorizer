//! The script's text: read and edited. Nothing here keeps anything or
//! runs anything.
//!
//! The rules:
//!
//! 1. **A line ends with a line feed**, and the last may end without
//!    one. A carriage return, alone or before a line feed, is written as
//!    a line feed in all that comes in: see [`tidy`]. So a line here is a
//!    line of Python's.
//! 2. **Lines are numbered from 1**, and shown as `<number>\t<line>`.
//! 3. **A script is [`LARGEST`] bytes at most.**

use std::fmt::Write as _;

use serde::Deserialize;

/// How large a script may be, in bytes: rule 3.
pub const LARGEST: usize = 256 * 1024;

/// How many lines one reading answers at most.
pub const READ: usize = 1000;

/// How many lines of a change are shown at most.
const SHOWN: usize = 100;

/// One replacement.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// The exact text to replace, whitespace included. It must occur
    /// exactly once, unless `all` is set.
    pub old_text: String,
    /// What to put in its place.
    pub new_text: String,
    /// Replace every occurrence.
    #[serde(default)]
    pub all: bool,
}

/// `text`, with every line ended as rule 1 says.
pub fn tidy(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Whether `text` may be a script: rule 3, and what the database cannot
/// keep.
pub fn fits(text: &str) -> Result<(), String> {
    if text.len() > LARGEST {
        return Err(format!("the script would be {} bytes, and is at most {LARGEST}", text.len()));
    }
    match text.contains('\0') {
        true => Err("a script has no null character in it".to_string()),
        false => Ok(()),
    }
}

/// Its lines, each with what ends it.
fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Lines `first` and on, numbered: rule 2.
fn numbered(lines: &[&str], first: usize) -> String {
    let mut shown = String::new();
    for (at, line) in lines.iter().enumerate() {
        let _ = writeln!(shown, "{}\t{}", first + at, line.trim_end_matches('\n'));
    }
    shown
}

/// Lines `start` to `end`, numbered, under a line that says which they
/// are.
pub fn read(text: &str, start: Option<usize>, end: Option<usize>) -> Result<String, String> {
    let lines = lines(text);
    if lines.is_empty() {
        return Ok("The script is empty.\n".to_string());
    }
    let start = start.unwrap_or(1);
    if start == 0 || start > lines.len() {
        return Err(format!("there is no line {start}: the script has {}, numbered from 1", lines.len()));
    }
    let asked = end.unwrap_or(lines.len()).min(lines.len());
    if asked < start {
        return Err(format!("`end_line`, {asked}, is before `start_line`, {start}"));
    }
    let end = asked.min(start + READ - 1);
    let mut shown = format!("Lines {start} to {end} of {}.\n", lines.len());
    if end < asked {
        let _ = writeln!(shown, "At most {READ} are answered at once: go on from line {}.", end + 1);
    }
    shown.push_str(&numbered(&lines[start - 1..end], start));
    Ok(shown)
}

/// Where `old` begins in `text`, every place, those that overlap
/// included: text that is there twice in any way names no one place.
fn places(text: &str, old: &str) -> Vec<usize> {
    let mut places = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(old) {
        places.push(from + at);
        from += at + text[from + at..].chars().next().map_or(1, char::len_utf8);
    }
    places
}

/// `text` with `edits` made, each on what the one before it left: all of
/// them, or none.
pub fn edit(text: &str, edits: &[Edit]) -> Result<String, String> {
    if edits.is_empty() {
        return Err("`edits` is empty".to_string());
    }
    let mut text = text.to_string();
    for (at, edit) in edits.iter().enumerate() {
        let (old, new) = (tidy(&edit.old_text), tidy(&edit.new_text));
        let wrong = |why: String| format!("edit {}: {why}. Nothing was changed", at + 1);
        if old.is_empty() {
            return Err(wrong("`old_text` is empty".to_string()));
        }
        let places = places(&text, &old);
        match places.len() {
            0 => return Err(wrong("`old_text` is not in the script".to_string())),
            1 => {}
            _ if edit.all => {}
            many => {
                let on: Vec<String> = places.iter().take(10).map(|place| (text[..*place].matches('\n').count() + 1).to_string()).collect();
                return Err(wrong(format!("`old_text` is in the script {many} times, at lines {}{}. Give more of the text around it, or set `all`", on.join(", "), if many > 10 { ", …" } else { "" })));
            }
        }
        text = text.replace(&old, &new);
        // Each is held to it, so that no edit multiplies what the last left.
        fits(&text).map_err(wrong)?;
    }
    Ok(text)
}

/// What is different in `new`, numbered, with three lines around it.
pub fn changed(old: &str, new: &str) -> String {
    let (old, new) = (lines(old), lines(new));
    let same = old.iter().zip(&new).take_while(|(old, new)| old == new).count();
    let shorter = old.len().min(new.len()) - same;
    let end = old.iter().rev().zip(new.iter().rev()).take(shorter).take_while(|(old, new)| old == new).count();
    let (first, last) = (same.saturating_sub(3), (new.len() - end + 3).min(new.len()));
    let mut shown = format!("The script has {} lines.\n", new.len());
    if new.is_empty() {
        return shown;
    }
    let shown_to = last.min(first + SHOWN);
    let _ = writeln!(shown, "Around the change, lines {} to {shown_to}{}:", first + 1, if shown_to < last { format!(" of a change that goes on to line {last}") } else { String::new() });
    shown.push_str(&numbered(&new[first..shown_to], first + 1));
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "one\ntwo\nthree\ntwo\n";

    fn one(old: &str, new: &str, all: bool) -> Edit {
        Edit { old_text: old.to_string(), new_text: new.to_string(), all }
    }

    #[test]
    fn a_script_is_read_by_its_lines() {
        assert_eq!(read(TEXT, None, None).expect("read"), "Lines 1 to 4 of 4.\n1\tone\n2\ttwo\n3\tthree\n4\ttwo\n");
        assert_eq!(read(TEXT, Some(4), Some(9)).expect("read"), "Lines 4 to 4 of 4.\n4\ttwo\n");
        assert_eq!(read("a\nb", Some(2), None).expect("read"), "Lines 2 to 2 of 2.\n2\tb\n");
        assert_eq!(read("", None, None).expect("read"), "The script is empty.\n");
        for (start, end) in [(Some(0), None), (Some(5), None), (Some(3), Some(2)), (None, Some(0))] {
            assert!(read(TEXT, start, end).is_err(), "{start:?} {end:?}");
        }
        let long = "x\n".repeat(READ + 5);
        let said = read(&long, None, None).expect("read");
        assert!(said.contains("go on from line 1001") && said.ends_with("1000\tx\n"));
        assert!(read(&long, Some(1001), None).expect("read").ends_with("1005\tx\n"));
        // What is asked for and given whole says nothing of more.
        assert!(!read(&long, Some(1), Some(READ)).expect("read").contains("go on"));
        // A range past any number is no overflow.
        assert!(read(TEXT, Some(1), Some(usize::MAX)).is_ok() && read(TEXT, Some(usize::MAX), None).is_err());
    }

    #[test]
    fn an_edit_is_of_one_place_or_of_all() {
        assert_eq!(edit(TEXT, &[one("three", "3", false)]).expect("edited"), "one\ntwo\n3\ntwo\n");
        assert_eq!(edit(TEXT, &[one("two", "2", true)]).expect("edited"), "one\n2\nthree\n2\n");
        // Each on what the one before it left, and across lines.
        assert_eq!(edit(TEXT, &[one("one\ntwo", "1", false), one("two", "2", false)]).expect("edited"), "1\nthree\n2\n");
        assert_eq!(edit(TEXT, &[one("one\r\ntwo", "a\r\nb", false)]).expect("edited"), "a\nb\nthree\ntwo\n");
        let twice = edit(TEXT, &[one("two", "2", false)]).expect_err("twice");
        assert!(twice.contains("2 times, at lines 2, 4"), "{twice}");
        assert!(edit("aaa", &[one("aa", "b", false)]).expect_err("overlapping").contains("2 times"));
        assert!(edit("ééé", &[one("é", "e", false)]).expect_err("three").contains("3 times"));
        let absent = edit(TEXT, &[one("one", "1", false), one("one", "1", false)]).expect_err("gone");
        assert!(absent.contains("edit 2") && absent.contains("not in the script"), "{absent}");
        assert!(edit(TEXT, &[]).is_err() && edit(TEXT, &[one("", "x", false)]).is_err());
        assert!(edit("aaaa", &[one("a", &"b".repeat(LARGEST), true)]).expect_err("large").contains("at most"));
    }

    #[test]
    fn a_change_is_shown_with_what_is_around_it() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        assert_eq!(changed(old, &old.replace("5\n", "five\n")), "The script has 9 lines.\nAround the change, lines 2 to 8:\n2\t2\n3\t3\n4\t4\n5\tfive\n6\t6\n7\t7\n8\t8\n");
        assert!(changed("a\na\n", "a\na\na\n").contains("3 lines"));
        assert!(changed("a\na\na\n", "a\n").contains("1 lines"));
        assert_eq!(changed("a\n", ""), "The script has 0 lines.\n");
        assert!(changed("", &"x\n".repeat(500)).contains("lines 1 to 100 of a change that goes on to line 500"));
    }

    #[test]
    fn a_script_is_tidied_and_held_to_its_size() {
        assert_eq!(tidy("a\r\nb\rc\n"), "a\nb\nc\n");
        assert!(fits(&"x".repeat(LARGEST)).is_ok() && fits(&"x".repeat(LARGEST + 1)).is_err() && fits("a\0").is_err());
    }
}
