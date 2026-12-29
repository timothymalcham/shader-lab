//! Changes to the text of a sequence that the strip in the window makes: a clip put in, moved,
//! trimmed or taken out. Everything else in the text stays as it was written, notes and empty
//! lines included.
//!
//! Clips are counted from zero, and transitions are not counted. A gap is counted by the clip
//! after it, so that the last one has the number of clips there are.

use crate::{
    render,
    strip::{Cut, Edge},
};
use std::{ops::Range, path::Path};

/// A section with the notes right above it, from the start of its first line to the end of its
/// last, without what separates it from the next.
struct Block {
    range: Range<usize>,
    /// Where the line after the section's name starts, or the text ends.
    body: usize,
    clip: bool,
}

fn blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    // Where the notes start that the line follows without an empty line between them.
    let mut notes = None;
    // Where the last section ends if those notes are its own.
    let mut trailing = None;
    let mut start = 0;
    for whole in text.split_inclusive('\n') {
        let line = whole.trim_end_matches(['\n', '\r']);
        let (from, end) = (start, start + line.len());
        start += whole.len();
        let content = line.trim();
        if content.starts_with('#') {
            // Notes right under a section are part of it, unless they lead up to another.
            let touches = trailing.is_some()
                || blocks
                    .last()
                    .is_some_and(|block| text[block.range.end..from].matches('\n').count() == 1);
            if touches {
                trailing = Some(end);
            }
            notes.get_or_insert(from);
            continue;
        }
        let name = content
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'));
        if name.is_none()
            && let (Some(end), Some(block)) = (trailing, blocks.last_mut())
        {
            block.range.end = end;
        }
        trailing = None;
        let notes = notes.take();
        if let Some(name) = name {
            blocks.push(Block {
                range: notes.unwrap_or(from)..end,
                body: start,
                clip: render::is_asset(Path::new(name.trim())),
            });
        } else if !content.is_empty()
            && let Some(block) = blocks.last_mut()
        {
            block.range.end = end;
        }
    }
    if let (Some(end), Some(block)) = (trailing, blocks.last_mut()) {
        block.range.end = end;
    }
    blocks
}

/// How many clips the text has.
pub fn clips(text: &str) -> usize {
    blocks(text).iter().filter(|block| block.clip).count()
}

/// Where the section of a clip starts, without the notes above it.
pub fn place(text: &str, index: usize) -> Option<usize> {
    let block = blocks(text)
        .into_iter()
        .filter(|block| block.clip)
        .nth(index)?;
    let header = text[..block.body].trim_end();
    Some(header.rfind('\n').map_or(0, |newline| newline + 1))
}

/// Puts a clip of the file `name` in a gap. A transition that is there leads to it.
pub fn insert(text: &str, gap: usize, name: &str) -> String {
    let mut section = format!("[{name}]");
    if !render::is_video(Path::new(name)) {
        section.push_str("\nseconds = 3");
    }
    let blocks = blocks(text);
    if let Some(next) = blocks.iter().filter(|block| block.clip).nth(gap) {
        let at = next.range.start;
        return format!("{}{section}\n\n{}", &text[..at], &text[at..]);
    }
    let end = match blocks.last() {
        Some(last) => last.range.end,
        None => text.trim_end().len(),
    };
    let (before, after) = text.split_at(end);
    let separator = if before.is_empty() { "" } else { "\n\n" };
    let after = if after.is_empty() { "\n" } else { after };
    format!("{before}{separator}{section}{after}")
}

/// Moves a clip to a gap. The transitions stay where they are, between other clips now.
pub fn shift(text: &str, index: usize, gap: usize) -> String {
    let places = blocks(text)
        .into_iter()
        .filter(|block| block.clip)
        .map(|block| block.range)
        .collect::<Vec<_>>();
    if index >= places.len() {
        return text.to_string();
    }
    let mut order = (0..places.len()).collect::<Vec<_>>();
    order.remove(index);
    order.insert(landing(index, gap).min(order.len()), index);

    let mut moved = String::with_capacity(text.len());
    let mut end = 0;
    for (place, from) in places.iter().zip(order) {
        moved.push_str(&text[end..place.start]);
        moved.push_str(&text[places[from].clone()]);
        end = place.end;
    }
    moved.push_str(&text[end..]);
    moved
}

/// The number that a clip has once it is moved to a gap.
pub fn landing(index: usize, gap: usize) -> usize {
    if gap > index { gap - 1 } else { gap }
}

/// Takes a clip out, with the transition that leads from it, or to it if it is the last.
pub fn remove(text: &str, index: usize) -> String {
    let blocks = blocks(text);
    let places = (0..blocks.len())
        .filter(|at| blocks[*at].clip)
        .collect::<Vec<_>>();
    let Some(&at) = places.get(index) else {
        return text.to_string();
    };
    let gone = match (places.get(index + 1), index.checked_sub(1)) {
        (Some(next), _) => at..*next,
        (None, Some(before)) => places[before] + 1..at + 1,
        (None, None) => at..at + 1,
    };
    let mut text = text.to_string();
    for block in blocks[gone].iter().rev() {
        let rest = &text[block.range.end..];
        let gap = rest.len() - rest.trim_start().len();
        text.replace_range(block.range.start..block.range.end + gap, "");
    }
    if places.len() == index + 1 {
        text.truncate(text.trim_end().len());
        if !text.is_empty() {
            text.push('\n');
        }
    }
    text
}

/// Writes where a clip starts and ends after one of its edges was moved.
pub fn trim(text: &str, index: usize, edge: Edge, cut: Cut) -> String {
    let set = |text: &str, name: &str, value: Option<f64>| set(text, index, name, value);
    let has = |name: &str| setting(text, index, name).is_some();
    if cut.still {
        return set(text, "seconds", Some(cut.seconds));
    }
    match edge {
        Edge::Start => {
            // Nothing is the start of the video.
            let text = &set(text, "from", (cut.from > 0.0).then_some(cut.from));
            match has("seconds") {
                true => set(text, "seconds", Some(cut.seconds)),
                false => text.to_string(),
            }
        }
        // Neither is the end of it.
        Edge::End if cut.to_the_end => set(&set(text, "to", None), "seconds", None),
        Edge::End if has("seconds") => set(text, "seconds", Some(cut.seconds)),
        Edge::End => set(text, "to", Some(cut.from + cut.seconds)),
    }
}

/// Where the last line of a clip that sets `name` is, with its line break, and where its value.
fn setting(text: &str, index: usize, name: &str) -> Option<(Range<usize>, Range<usize>)> {
    let block = blocks(text)
        .into_iter()
        .filter(|block| block.clip)
        .nth(index)?;
    let mut start = block.body;
    let mut found = None;
    for line in text.get(block.body..block.range.end)?.split_inclusive('\n') {
        let from = start;
        start += line.len();
        if line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((left, right)) = line.split_once('=')
            && left.trim() == name
        {
            let value = from + left.len() + 1 + (right.len() - right.trim_start().len());
            // The last line of a section is cut off before its break.
            let rest = &text[start..];
            let end = match line.ends_with('\n') {
                true => start,
                false => start + rest.find('\n').map_or(rest.len(), |at| at + 1),
            };
            found = Some((from..end, value..value + right.trim().len()));
        }
    }
    found
}

/// Sets a number of seconds of a clip, or takes the line out.
fn set(text: &str, index: usize, name: &str, value: Option<f64>) -> String {
    let mut text = text.to_string();
    match (setting(&text, index, name), value) {
        (Some((_, place)), Some(value)) => text.replace_range(place, &seconds(value)),
        (Some((line, _)), None) => text.replace_range(line, ""),
        (None, None) => {}
        (None, Some(value)) => {
            // `to` goes under `from`, and everything else right under the name.
            let above = match name {
                "to" => setting(&text, index, "from").map(|(line, _)| line.end),
                _ => None,
            };
            let body = || {
                let block = blocks(&text)
                    .into_iter()
                    .filter(|block| block.clip)
                    .nth(index);
                block.map(|block| block.body)
            };
            if let Some(at) = above.or_else(body) {
                let line = format!("{name} = {}\n", seconds(value));
                let line = match text[..at].ends_with('\n') {
                    true => line,
                    false => format!("\n{line}"),
                };
                text.insert_str(at, &line);
            }
        }
    }
    text
}

/// A time as it is written by hand, to the millisecond.
fn seconds(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\
# About all of it.
rate = 30

# The sea.
[a.mp4]
from = 1
to = 4
# A note of its own.

[push]
seconds = 0.5

[b.png]
seconds = 3

# Between two.

[c.mp4]
look = dim
";

    fn cut(from: f64, seconds: f64) -> Cut {
        Cut {
            from,
            seconds,
            still: false,
            to_the_end: false,
        }
    }

    #[test]
    fn a_clip_moves_with_its_notes_and_transitions_stay() {
        let moved = "\
# About all of it.
rate = 30

[c.mp4]
look = dim

[push]
seconds = 0.5

# The sea.
[a.mp4]
from = 1
to = 4
# A note of its own.

# Between two.

[b.png]
seconds = 3
";
        assert_eq!(shift(TEXT, 2, 0), moved);
        // And back again.
        assert_eq!(shift(moved, 0, 3), TEXT);
        // The gaps on either side of a clip leave it where it is.
        assert_eq!(shift(TEXT, 1, 1), TEXT);
        assert_eq!(shift(TEXT, 1, 2), TEXT);
        assert_eq!((landing(2, 0), landing(0, 3), landing(1, 2)), (0, 2, 1));
        // The last line needs no break.
        assert_eq!(shift("[a.mp4]\n[b.png]", 1, 0), "[b.png]\n[a.mp4]");
    }

    #[test]
    fn a_clip_is_put_in_a_gap() {
        let text = "[a.mp4]\n\n[push]\n\n# Last.\n[b.png]\nseconds = 1\n";
        assert_eq!(insert(text, 0, "c.mp4"), format!("[c.mp4]\n\n{text}"));
        // The transition before the gap leads to it.
        assert_eq!(
            insert(text, 1, "d/e.jpg"),
            "[a.mp4]\n\n[push]\n\n[d/e.jpg]\nseconds = 3\n\n# Last.\n[b.png]\nseconds = 1\n"
        );
        assert_eq!(insert(text, 2, "c.mp4"), format!("{text}\n[c.mp4]\n"));
        // Into a file without clips, or without anything.
        assert_eq!(insert("", 0, "c.mp4"), "[c.mp4]\n");
        assert_eq!(insert("rate = 30\n", 0, "c.mp4"), "rate = 30\n\n[c.mp4]\n");
        assert_eq!((clips(text), clips("rate = 30")), (2, 0));
    }

    #[test]
    fn a_clip_goes_with_one_transition() {
        let text = "[a.mp4]\n\n[push]\n\n[b.png]\nseconds = 1\n\n[fade]\n\n[c.mp4]\n";
        assert_eq!(
            remove(text, 0),
            "[b.png]\nseconds = 1\n\n[fade]\n\n[c.mp4]\n"
        );
        assert_eq!(remove(text, 1), "[a.mp4]\n\n[push]\n\n[c.mp4]\n");
        assert_eq!(
            remove(text, 2),
            "[a.mp4]\n\n[push]\n\n[b.png]\nseconds = 1\n"
        );
        assert_eq!(remove("# All.\n\n[a.mp4]\n", 0), "# All.\n");
        assert!(remove(TEXT, 1).contains("# Between two."));
    }

    #[test]
    fn a_trim_changes_only_its_own_lines() {
        let trimmed = trim(TEXT, 0, Edge::Start, cut(1.5, 2.5));
        assert_eq!(trimmed, TEXT.replace("from = 1", "from = 1.5"));
        let trimmed = trim(TEXT, 0, Edge::End, cut(1.0, 2.0 + 1.0 / 30.0));
        assert_eq!(trimmed, TEXT.replace("to = 4", "to = 3.033"));
        // The start and the end of the video are not written.
        assert_eq!(
            trim(TEXT, 0, Edge::Start, cut(0.0, 4.0)),
            TEXT.replace("from = 1\n", "")
        );
        let whole = Cut {
            to_the_end: true,
            ..cut(1.0, 5.0)
        };
        assert_eq!(
            trim(TEXT, 0, Edge::End, whole),
            TEXT.replace("to = 4\n", "")
        );
        // Lines that are not there yet.
        assert_eq!(
            trim(TEXT, 2, Edge::End, cut(0.0, 2.0)),
            TEXT.replace("[c.mp4]\n", "[c.mp4]\nto = 2\n")
        );
        assert_eq!(
            trim("[a.mp4]\nfrom = 1", 0, Edge::End, cut(1.0, 2.0)),
            "[a.mp4]\nfrom = 1\nto = 3\n"
        );
        assert_eq!(
            trim("[a.mp4]", 0, Edge::Start, cut(1.0, 2.0)),
            "[a.mp4]\nfrom = 1\n"
        );
        // One that goes by its length keeps doing so.
        assert_eq!(
            trim("[a.mp4]\nseconds = 2\n", 0, Edge::Start, cut(0.5, 1.5)),
            "[a.mp4]\nfrom = 0.5\nseconds = 1.5\n"
        );
        // A still only has a length, whichever side is moved.
        let still = Cut {
            still: true,
            ..cut(0.0, 4.0)
        };
        assert_eq!(
            trim(TEXT, 1, Edge::Start, still),
            TEXT.replace("seconds = 3", "seconds = 4")
        );
    }

    #[test]
    fn a_clip_is_found_in_the_text() {
        assert_eq!(place(TEXT, 0), TEXT.find("[a.mp4]"));
        assert_eq!(place(TEXT, 2), TEXT.find("[c.mp4]"));
        assert_eq!(place("[a.mp4]", 0), Some(0));
        assert_eq!(place(TEXT, 3), None);
    }
}
