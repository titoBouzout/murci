//! Merge conflict markers: the block a line is in, and what taking a side of it
//! leaves behind.

use ropey::Rope;

/// How far from a caret a marker is looked for, in lines. A conflict is a
/// screenful or two, and a file with none in it must not be walked end to end
/// on every press.
const SCAN: usize = 5000;

/// Which side of a conflict stays.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Keep {
    /// Above the `=======`: the branch being merged into.
    Mine,
    /// Below it: the branch coming in.
    Theirs,
    /// Mine, then theirs.
    Both,
}

/// A conflict, by the lines its markers are on.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Block {
    pub start: usize,
    /// `|||||||`, the common ancestor, when the merge was asked for `diff3`.
    pub base: Option<usize>,
    pub middle: usize,
    pub end: usize,
}

/// Whether `line` is a marker of this kind: seven of the character, then the
/// end of the line or a space and a label.
fn marker(text: &Rope, line: usize, mark: char) -> bool {
    let row = text.line(line);
    (0..7).all(|i| row.get_char(i) == Some(mark))
        && row.get_char(7).is_none_or(|c| matches!(c, ' ' | '\n' | '\r'))
}

/// The conflict `line` is inside, markers included.
pub fn block_at(text: &Rope, line: usize) -> Option<Block> {
    let lines = text.len_lines();
    if line >= lines {
        return None;
    }
    let mut start = None;
    for at in (line.saturating_sub(SCAN)..=line).rev() {
        if marker(text, at, '<') {
            start = Some(at);
            break;
        }
        // The end of an earlier conflict: this line is outside any.
        if at != line && marker(text, at, '>') {
            return None;
        }
    }
    let start = start?;
    let (mut base, mut middle) = (None, None);
    for at in start + 1..lines.min(start + 1 + SCAN) {
        if marker(text, at, '<') {
            return None;
        }
        if middle.is_none() && base.is_none() && marker(text, at, '|') {
            base = Some(at);
        } else if middle.is_none() && marker(text, at, '=') {
            middle = Some(at);
        } else if marker(text, at, '>') {
            let middle = middle?;
            return (line <= at).then_some(Block { start, base, middle, end: at });
        }
    }
    None
}

/// Whether any of these lines, ascending, is inside a conflict. What was read for
/// one is not read again for the next.
pub fn is_any_inside(text: &Rope, lines: impl IntoIterator<Item = usize>) -> bool {
    let mut outside: Option<usize> = None;
    lines.into_iter().any(|line| {
        // With none starting in between, it is as far outside as the one before.
        let may_be = outside.is_none_or(|was| line - was > SCAN || (was + 1..=line).any(|at| marker(text, at, '<')));
        outside = Some(line);
        may_be && block_at(text, line).is_some()
    })
}

/// What taking `keep` of `block` replaces: where it starts, the text it
/// removes and the text it leaves.
pub fn resolve(text: &Rope, block: &Block, keep: Keep) -> (usize, String, String) {
    let at = |line: usize| match line < text.len_lines() {
        true => text.line_to_char(line),
        false => text.len_chars(),
    };
    let lines = |from: usize, to: usize| text.slice(at(from)..at(to)).to_string();
    let mine = lines(block.start + 1, block.base.unwrap_or(block.middle));
    let theirs = lines(block.middle + 1, block.end);
    let mut inserted = match keep {
        Keep::Mine => mine,
        Keep::Theirs => theirs,
        Keep::Both => mine + &theirs,
    };
    // The closing marker was the last line and had no terminator; neither does
    // what replaces it.
    let last = at(block.end + 1) == text.len_chars() && !text.line(block.end).to_string().ends_with('\n');
    if last {
        let trimmed = inserted.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s));
        if let Some(trimmed) = trimmed {
            inserted = trimmed.to_string();
        }
    }
    let start = at(block.start);
    (start, lines(block.start, block.end + 1), inserted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "a\n<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> other\nb\n";

    fn taken(text: &str, line: usize, keep: Keep) -> Option<String> {
        let rope = Rope::from_str(text);
        let block = block_at(&rope, line)?;
        let (start, removed, inserted) = resolve(&rope, &block, keep);
        let mut out = rope.clone();
        out.remove(start..start + removed.chars().count());
        out.insert(start, &inserted);
        Some(out.to_string())
    }

    #[test]
    fn a_side_is_taken_from_any_line_of_the_conflict() {
        for line in 1..=5 {
            assert_eq!(taken(FILE, line, Keep::Mine).as_deref(), Some("a\nmine\nb\n"));
        }
        assert_eq!(taken(FILE, 3, Keep::Theirs).as_deref(), Some("a\ntheirs\nb\n"));
        assert_eq!(taken(FILE, 4, Keep::Both).as_deref(), Some("a\nmine\ntheirs\nb\n"));
    }

    /// Many lines asked about at once are answered as each would be.
    #[test]
    fn any_line_inside_is_found_among_many() {
        let halves = [FILE, "a\n", "<<<<<<< a\nx\n>>>>>>> b\n", "<<<<<<< a\n=======\n", ">>>>>>> b\n"];
        for first in halves {
            for second in halves {
                let text = Rope::from_str(&format!("{first}{second}{first}"));
                let lines: Vec<usize> = (0..text.len_lines()).collect();
                for from in 0..lines.len() {
                    for step in 1..4 {
                        let asked = || lines[from..].iter().copied().step_by(step);
                        assert_eq!(is_any_inside(&text, asked()), asked().any(|line| block_at(&text, line).is_some()), "{text} from {from} by {step}");
                    }
                }
            }
        }
    }

    #[test]
    fn outside_a_conflict_there_is_nothing_to_take() {
        assert_eq!(taken(FILE, 0, Keep::Mine), None);
        assert_eq!(taken(FILE, 6, Keep::Mine), None);
        // Seven is a marker; eight is a line of equals signs.
        assert_eq!(taken("<<<<<<<<\nx\n========\ny\n>>>>>>>>\n", 1, Keep::Mine), None);
        assert_eq!(taken("<<<<<<< a\nx\n>>>>>>> b\n", 1, Keep::Mine), None, "no middle");
    }

    #[test]
    fn the_ancestor_is_neither_side() {
        let diff3 = "<<<<<<< HEAD\nmine\n||||||| base\nold\n=======\ntheirs\n>>>>>>> x\n";
        assert_eq!(taken(diff3, 3, Keep::Mine).as_deref(), Some("mine\n"));
        assert_eq!(taken(diff3, 3, Keep::Both).as_deref(), Some("mine\ntheirs\n"));
    }

    #[test]
    fn a_conflict_at_the_end_of_the_file_leaves_it_ending_as_it_did() {
        let text = "<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> x";
        assert_eq!(taken(text, 0, Keep::Theirs).as_deref(), Some("theirs"));
    }
}
