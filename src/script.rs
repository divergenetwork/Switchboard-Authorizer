//! The script's text: edited by its lines, and compared. Nothing here
//! keeps anything or runs anything.
//!
//! The rules:
//!
//! 1. **A line ends with a line feed**, and the last may end without
//!    one. A carriage return, alone or before a line feed, is written as
//!    a line feed in all that comes in: see [`tidy`]. So a line here is a
//!    line of Python's.
//! 2. **Lines are numbered from 1.**
//! 3. **A script is [`LARGEST`] bytes at most.**

use std::fmt::Write as _;
use std::ops::Range;

use imara_diff::{Algorithm, Diff, InternedInput};
use serde::Deserialize;

/// How large a script may be, in bytes: rule 3.
pub const LARGEST: usize = 256 * 1024;

/// How many lines are shown around what changed.
const AROUND: usize = 3;

/// The most that is compared line by line: see [`differences`].
const COMPARED: usize = 100_000_000;

/// One change of the script's lines.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// Put `text` in the place of lines `start_line` to `end_line`.
    Replace {
        start_line: usize,
        end_line: usize,
        text: String,
    },
    /// Put `text` after the line `after_line`. 0 is the top.
    Insert {
        after_line: usize,
        text: String,
    },
    /// Delete lines `start_line` to `end_line`.
    Delete {
        start_line: usize,
        end_line: usize,
    },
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

/// Lines `start` to `end` as they are, as far as there are such lines:
/// what is outside the script is passed over.
pub fn read(text: &str, start: Option<usize>, end: Option<usize>) -> String {
    let first = start.unwrap_or(1).max(1);
    lines(text).into_iter().take(end.unwrap_or(usize::MAX)).skip(first - 1).collect()
}

/// An edit, as what it does to the lines there are: at `at`, how many
/// lines stay before it, `removed` lines go and `text` comes.
struct Cut {
    at: usize,
    removed: usize,
    text: String,
    /// Which edit it is, from 1.
    edit: usize,
}

/// `edit`, the `number`th, of a script of `count` lines.
fn cut(edit: &Edit, number: usize, count: usize) -> Result<Cut, String> {
    let range = |start: usize, end: usize| match start {
        _ if start == 0 || end < start || end > count => Err(format!("there are no lines {start} to {end}: the script has {count}, numbered from 1")),
        _ => Ok((start - 1, end + 1 - start)),
    };
    let whole = |text: &str| match text.is_empty() {
        true => Err("`text` is empty: use `delete` to delete lines, and \"\\n\" for a blank line".to_string()),
        // What is put in is whole lines: no line after it joins it.
        false => Ok(format!("{}\n", tidy(text).strip_suffix('\n').map(str::to_string).unwrap_or_else(|| tidy(text)))),
    };
    let (at, removed, text) = match edit {
        Edit::Replace { start_line, end_line, text } => {
            let (at, removed) = range(*start_line, *end_line)?;
            (at, removed, whole(text)?)
        }
        Edit::Delete { start_line, end_line } => {
            let (at, removed) = range(*start_line, *end_line)?;
            (at, removed, String::new())
        }
        Edit::Insert { after_line, .. } if *after_line > count => return Err(format!("there is no line {after_line}: the script has {count}")),
        Edit::Insert { after_line, text } => (*after_line, 0, whole(text)?),
    };
    Ok(Cut { at, removed, text, edit: number })
}

/// `text` with `edits` made, all of them or none. Every line number is of
/// `text` as it is given, and no two edits are of the same lines.
pub fn edit(text: &str, edits: &[Edit]) -> Result<String, String> {
    if edits.is_empty() {
        return Err("`edits` is empty".to_string());
    }
    let lines = lines(text);
    let mut cuts = Vec::with_capacity(edits.len());
    for (number, edit) in (1..).zip(edits) {
        cuts.push(cut(edit, number, lines.len()).map_err(|why| format!("edit {number}: {why}. Nothing was changed"))?);
    }
    // What is inserted before a line comes before what replaces it, and
    // what is inserted at one place stays in the order given.
    cuts.sort_by_key(|cut| (cut.at, cut.removed > 0, cut.edit));
    let mut edited = String::with_capacity(text.len());
    let (mut next, mut last) = (0, 0);
    for cut in cuts {
        if cut.at < next {
            return Err(format!("edits {} and {} are of the same lines. Nothing was changed", last.min(cut.edit), last.max(cut.edit)));
        }
        edited.extend(lines[next..cut.at].iter().copied());
        // Nor does what is put in join a last line that nothing ends.
        if !cut.text.is_empty() && !edited.is_empty() && !edited.ends_with('\n') {
            edited.push('\n');
        }
        edited.push_str(&cut.text);
        next = cut.at + cut.removed;
        if cut.removed > 0 {
            last = cut.edit;
        }
    }
    edited.extend(lines[next..].iter().copied());
    Ok(edited)
}

/// Where `new` differs from `old`, in order: the lines that went, by where
/// they are in `old`, and those that came, by where they are in `new`.
///
/// Comparing takes as long as the lines that differ on one side, times
/// those on the other. Over [`COMPARED`] of that, they are one difference,
/// whole.
fn differences(old: &[&str], new: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    let first = old.iter().zip(new).take_while(|(old, new)| old == new).count();
    let (old_rest, new_rest) = (&old[first..], &new[first..]);
    let same = old_rest.iter().rev().zip(new_rest.iter().rev()).take_while(|(old, new)| old == new).count();
    let (gone, come) = (old_rest.len() - same, new_rest.len() - same);
    if gone.saturating_mul(come) > COMPARED {
        return vec![(first..first + gone, first..first + come)];
    }
    let (old, new) = (old.concat(), new.concat());
    let input = InternedInput::new(old.as_str(), new.as_str());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    diff.hunks().map(|hunk| (hunk.before.start as usize..hunk.before.end as usize, hunk.after.start as usize..hunk.after.end as usize)).collect()
}

/// How `new` differs from `old`: each line that went as `-<number>`, by
/// its number in `old`, each that came as `+<number>`, by its number in
/// `new`, and the lines around them by theirs in `new`.
pub fn changed(old: &str, new: &str) -> String {
    let (old, new) = (lines(old), lines(new));
    let mut shown = format!("The active script has {} lines now.\n", new.len());
    let mut show = |mark: char, lines: &[&str], range: Range<usize>| {
        for (at, line) in range.clone().zip(&lines[range]) {
            let _ = writeln!(shown, "{mark}{}\t{}", at + 1, line.trim_end_matches('\n'));
        }
    };
    let differences = differences(&old, &new);
    // How much of `new` is shown already.
    let mut next = 0;
    for (at, (gone, come)) in differences.iter().enumerate() {
        let from = come.start.saturating_sub(AROUND).max(next);
        show(' ', &new, from..come.start);
        show('-', &old, gone.clone());
        show('+', &new, come.clone());
        next = (come.end + AROUND).min(differences.get(at + 1).map_or(new.len(), |(_, come)| come.start));
        show(' ', &new, come.end..next);
    }
    shown
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const TEXT: &str = "1\n2\n3\n4\n5\n";

    /// `text` with the edits an agent writes as `edits`.
    fn made(text: &str, edits: serde_json::Value) -> Result<String, String> {
        edit(text, &serde_json::from_value::<Vec<Edit>>(edits).map_err(|error| error.to_string())?)
    }

    fn replace(start: usize, end: usize, text: &str) -> serde_json::Value {
        json!({ "replace": { "start_line": start, "end_line": end, "text": text } })
    }

    fn insert(after: usize, text: &str) -> serde_json::Value {
        json!({ "insert": { "after_line": after, "text": text } })
    }

    fn delete(start: usize, end: usize) -> serde_json::Value {
        json!({ "delete": { "start_line": start, "end_line": end } })
    }

    #[test]
    fn what_a_range_covers_is_read() {
        for (start, end, said) in [
            (None, None, TEXT),
            (Some(2), Some(3), "2\n3\n"),
            (Some(4), None, "4\n5\n"),
            (None, Some(1), "1\n"),
            (Some(4), Some(900), "4\n5\n"),
            (Some(0), Some(usize::MAX), TEXT),
            (Some(6), Some(9), ""),
            (Some(usize::MAX), None, ""),
            (Some(3), Some(2), ""),
            (None, Some(0), ""),
        ] {
            assert_eq!(read(TEXT, start, end), said, "{start:?} {end:?}");
        }
        assert_eq!((read("a\nb", Some(2), None).as_str(), read("", None, None).as_str()), ("b", ""));
    }

    #[test]
    fn lines_are_replaced_inserted_and_deleted() {
        for (edits, said) in [
            (json!([replace(1, 1, "a")]), "a\n2\n3\n4\n5\n"),
            (json!([replace(5, 5, "a\n")]), "1\n2\n3\n4\na\n"),
            (json!([replace(2, 4, "a\r\nb")]), "1\na\nb\n5\n"),
            (json!([replace(1, 5, "a")]), "a\n"),
            (json!([insert(0, "a")]), "a\n1\n2\n3\n4\n5\n"),
            (json!([insert(5, "a\nb\n")]), "1\n2\n3\n4\n5\na\nb\n"),
            (json!([delete(1, 1)]), "2\n3\n4\n5\n"),
            (json!([delete(4, 5)]), "1\n2\n3\n"),
            (json!([delete(1, 5)]), ""),
            // A blank line is a line, and so are two.
            (json!([insert(1, "\n")]), "1\n\n2\n3\n4\n5\n"),
            (json!([replace(2, 5, "\n\n")]), "1\n\n\n"),
            // Every number is of the script as it was, in whatever order.
            (json!([insert(4, "d"), delete(1, 2), replace(3, 3, "c\nc")]), "c\nc\n4\nd\n5\n"),
            (json!([insert(2, "b"), insert(2, "a")]), "1\n2\nb\na\n3\n4\n5\n"),
            // Beside one another is not over one another.
            (json!([replace(2, 3, "a"), replace(4, 4, "b"), insert(1, "x"), insert(3, "y")]), "1\nx\na\ny\nb\n5\n"),
        ] {
            assert_eq!(made(TEXT, edits.clone()).as_deref(), Ok(said), "{edits}");
        }
    }

    #[test]
    fn a_last_line_that_nothing_ends_is_joined_by_nothing() {
        assert_eq!(made("a\nb", json!([insert(2, "c")])).as_deref(), Ok("a\nb\nc\n"));
        assert_eq!(made("a\nb", json!([insert(1, "c")])).as_deref(), Ok("a\nc\nb"));
        assert_eq!(made("a\nb", json!([replace(2, 2, "c")])).as_deref(), Ok("a\nc\n"));
        assert_eq!(made("a\nb", json!([delete(1, 1)])).as_deref(), Ok("b"));
        assert_eq!(made("", json!([insert(0, "a")])).as_deref(), Ok("a\n"));
    }

    #[test]
    fn an_edit_that_cannot_be_made_changes_nothing() {
        for (edits, why) in [
            (json!([]), "is empty"),
            (json!([replace(0, 1, "a")]), "no lines 0 to 1"),
            (json!([replace(3, 2, "a")]), "no lines 3 to 2"),
            (json!([delete(5, 6)]), "the script has 5"),
            (json!([delete(1, usize::MAX)]), "the script has 5"),
            (json!([insert(6, "a")]), "no line 6"),
            (json!([insert(1, "a"), replace(1, 1, "")]), "edit 2: `text` is empty: use `delete`"),
            (json!([insert(1, "")]), "is empty"),
            (json!([replace(2, 4, "a"), delete(4, 5)]), "edits 1 and 2 are of the same lines"),
            (json!([delete(3, 3), insert(0, "x"), replace(1, 5, "a")]), "edits 1 and 3"),
            (json!([insert(3, "a"), replace(3, 4, "b")]), "edits 1 and 2"),
            (json!([delete(2, 2), delete(2, 2)]), "edits 1 and 2"),
            (json!([{ "delete": { "start_line": 1, "end_line": 1, "text": "x" } }]), "unknown field"),
            (json!([{ "remove": { "start_line": 1, "end_line": 1 } }]), "unknown variant"),
            (json!([{ "delete": { "start_line": 1 } }]), "missing field"),
        ] {
            let said = made(TEXT, edits.clone()).expect_err("refused");
            assert!(said.contains(why), "{edits}: {said}");
        }
    }

    #[test]
    fn what_changed_is_shown() {
        let old: String = (1..=20).map(|line| format!("{line}\n")).collect();
        let new = made(&old, json!([delete(2, 2), replace(15, 15, "x\ny")])).expect("edited");
        assert_eq!(changed(&old, &new), "The active script has 20 lines now.\n 1\t1\n-2\t2\n 2\t3\n 3\t4\n 4\t5\n 11\t12\n 12\t13\n 13\t14\n-15\t15\n+14\tx\n+15\ty\n 16\t16\n 17\t17\n 18\t18\n");
        // Near one another, what is between them is shown once.
        assert_eq!(changed("1\n2\n3\n4\n", "a\n2\n3\nb\n"), "The active script has 4 lines now.\n-1\t1\n+1\ta\n 2\t2\n 3\t3\n-4\t4\n+4\tb\n");
        assert_eq!(changed("a\n", ""), "The active script has 0 lines now.\n-1\ta\n");
        assert_eq!(changed("", "a"), "The active script has 1 lines now.\n+1\ta\n");
    }

    #[test]
    fn a_large_script_changed_on_every_line_is_compared_at_once() {
        let of = |letter: char| (0..LARGEST / 8).map(|line| format!("{letter}{line:06}\n")).collect::<String>();
        let began = std::time::Instant::now();
        assert!(changed(&of('a'), &of('b')).len() > LARGEST);
        // And where most lines are one another's.
        let same = |line: &str| line.repeat(LARGEST / line.len());
        changed(&same("x\ny\n"), &same("y\nx\nx\n"));
        changed(&"x\ny\n".repeat(4900), &"y\nx\nx\n".repeat(3300));
        assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
    }

    #[test]
    fn a_script_is_tidied_and_held_to_its_size() {
        assert_eq!(tidy("a\r\nb\rc\n"), "a\nb\nc\n");
        assert!(fits(&"x".repeat(LARGEST)).is_ok() && fits(&"x".repeat(LARGEST + 1)).is_err() && fits("a\0").is_err());
    }
}
