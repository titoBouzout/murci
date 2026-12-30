//! The colours of one document: a map for each stretch of it that is on screen.
//!
//! Views of one file look at different ends of it, and a map for one end must
//! not take away the other's, or the two would ask in turns for ever.

use crate::syntax::HighlightMap;

/// The lines a view draws, and how many characters into them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    pub first: usize,
    pub last: usize,
    pub reach: usize,
}

#[derive(Debug)]
struct Part {
    version: u64,
    map: HighlightMap,
}

impl Part {
    fn covers(&self, lines: Lines) -> bool {
        self.map.covers(lines.first, lines.last, lines.reach)
    }

    /// How many of these lines it answers for.
    fn shared(&self, lines: Lines) -> usize {
        (self.map.first + self.map.lines.len()).min(lines.last).saturating_sub(self.map.first.max(lines.first))
    }
}

#[derive(Debug, Default)]
pub struct Highlights {
    /// The last to arrive first. Bounded by the views on screen.
    parts: Vec<Part>,
    /// How many have arrived, for what is worked out from them.
    arrived: u64,
    /// A pass over the document is running.
    pub inflight: bool,
    /// Something changed while it was: ask again when it ends.
    pub dirty: bool,
}

impl Highlights {
    /// The last to arrive.
    pub fn get(&self) -> Option<&HighlightMap> {
        self.parts.first().map(|part| &part.map)
    }

    pub fn get_mut(&mut self) -> Option<&mut HighlightMap> {
        self.parts.first_mut().map(|part| &mut part.map)
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut HighlightMap> {
        self.parts.iter_mut().map(|part| &mut part.map)
    }

    /// Those made from this text, in its order.
    pub fn fresh(&self, version: u64) -> Vec<&HighlightMap> {
        let mut maps: Vec<&HighlightMap> = self.parts.iter().filter(|part| part.version == version).map(|part| &part.map).collect();
        maps.sort_by_key(|map| map.first);
        maps
    }

    /// Where the topmost of them starts.
    pub fn first_line(&self) -> usize {
        self.parts.iter().map(|part| part.map.first).min().unwrap_or(0)
    }

    pub fn arrived(&self) -> u64 {
        self.arrived
    }

    /// Whether the last to arrive is of another text than this.
    pub fn is_stale(&self, version: u64) -> bool {
        self.parts.first().map_or(0, |part| part.version) != version
    }

    /// Whether one of them says all there is to say of these lines of this text.
    pub fn answers(&self, lines: Lines, version: u64) -> bool {
        self.parts.iter().any(|part| part.version == version && part.covers(lines))
    }

    /// What to draw these lines with, of this text or of one before.
    pub fn over(&self, lines: Lines) -> Option<&HighlightMap> {
        let whole = self.parts.iter().find(|part| part.covers(lines));
        // The last of equals is the one kept, and that is to be the newest.
        whole.or_else(|| self.parts.iter().rev().max_by_key(|part| part.shared(lines))).map(|part| &part.map)
    }

    /// The one a line is in, or the newest, which may know it as one pinned above.
    fn part_on(&self, line: usize) -> Option<&Part> {
        let within = |part: &&Part| (part.map.first..part.map.first + part.map.lines.len()).contains(&line);
        self.parts.iter().find(within).or(self.parts.first())
    }

    pub fn on(&self, line: usize) -> Option<&HighlightMap> {
        self.part_on(line).map(|part| &part.map)
    }

    /// The same, where it was made from this text.
    pub fn fresh_on(&self, line: usize, version: u64) -> Option<&HighlightMap> {
        self.part_on(line).filter(|part| part.version == version).map(|part| &part.map)
    }

    /// Whether a line is coloured as far as `reach` characters into it.
    pub fn reaches(&self, line: usize, reach: usize) -> bool {
        self.parts.iter().any(|part| part.covers(Lines { first: line, last: line + 1, reach }))
    }

    pub fn overlaps(&self, map: &HighlightMap) -> bool {
        self.parts.iter().any(|part| part.map.overlaps(map))
    }

    /// Take a map in the place of all there is. False for one of an older text
    /// than the last, which is dropped.
    pub fn accept(&mut self, version: u64, map: HighlightMap) -> bool {
        self.accept_beside(version, map, &[])
    }

    /// The same, keeping what draws the lines it leaves out of those `wanted`.
    pub fn accept_beside(&mut self, version: u64, map: HighlightMap, wanted: &[Lines]) -> bool {
        if self.parts.first().is_some_and(|part| version < part.version) {
            return false;
        }
        let new = Part { version, map };
        let mut kept = vec![false; self.parts.len()];
        for lines in wanted.iter().filter(|lines| !new.covers(**lines)) {
            let best = self.parts.iter().enumerate().rev().max_by_key(|(_, part)| (part.covers(*lines), part.shared(*lines)));
            if let Some((at, _)) = best.filter(|(_, part)| part.shared(*lines) > new.shared(*lines)) {
                kept[at] = true;
            }
        }
        let mut kept = kept.into_iter();
        self.parts.retain(|_| kept.next().unwrap_or(false));
        self.parts.insert(0, new);
        self.arrived += 1;
        true
    }

    /// Keep them to be drawn, and say they are of a text that is gone.
    pub fn stale(&mut self) {
        for part in &mut self.parts {
            part.version = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(first: usize, last: usize) -> HighlightMap {
        HighlightMap { first, lines: vec![Box::from([crate::syntax::Span { start: 0, end: 1, scope: 0 }]); last - first], ..Default::default() }
    }

    fn lines(first: usize, last: usize) -> Lines {
        Lines { first, last, reach: 0 }
    }

    #[test]
    fn each_end_looked_at_keeps_its_colours() {
        let (top, end) = (lines(0, 50), lines(900, 950));
        let mut colours = Highlights::default();
        assert!(colours.accept_beside(3, map(0, 114), &[top, end]));
        assert!(colours.accept_beside(3, map(836, 1000), &[top, end]));
        assert!(colours.answers(top, 3) && colours.answers(end, 3));
        assert_eq!((colours.on(20).unwrap().first, colours.on(900).unwrap().first), (0, 836));

        // An edit is answered for one of them first: the other is still drawn.
        assert!(colours.accept_beside(4, map(0, 114), &[top, end]));
        assert!(colours.answers(top, 4) && !colours.answers(end, 4));
        assert_eq!(colours.over(end).unwrap().first, 836);
        assert!(colours.fresh_on(900, 4).is_none());
        assert!(!colours.accept_beside(3, map(836, 1000), &[top, end]), "an older text");

        // And what nobody looks at any more goes.
        let middle = lines(500, 550);
        assert!(colours.accept_beside(4, map(436, 614), &[top, middle]));
        assert_eq!(colours.parts.len(), 2);
        assert!(colours.on(900).unwrap().line(900).is_empty());
    }

    #[test]
    fn stale_is_still_drawn() {
        let mut colours = Highlights::default();
        colours.accept(7, map(0, 10));
        colours.stale();
        assert!(colours.is_stale(7) && !colours.answers(lines(0, 5), 7));
        assert!(colours.over(lines(0, 5)).is_some());
    }
}
