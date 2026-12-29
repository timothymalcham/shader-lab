//! Changes to the text of a sequence that the strip in the window makes: a clip put in, moved,
//! trimmed, cut in two, given a look or taken out, a transition put in, set or taken out, and
//! the whole sequence given a look.
//! Everything else in the text stays as it was written, notes and empty lines included.
//!
//! Clips are counted from zero, and transitions are not counted. A gap is counted by the clip
//! after it, so that the last one has the number of clips there are.

use super::of_look;
use crate::{
    render, shader,
    strip::{Cut, Edge, Spot},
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

/// The section of a clip, or of the transition after one, or what is above all of them.
fn find(text: &str, spot: Spot) -> Option<Block> {
    let mut blocks = blocks(text).into_iter();
    match spot {
        Spot::Whole => {
            let end = blocks.next().map_or(text.len(), |block| block.range.start);
            Some(Block {
                range: 0..text[..end].trim_end().len(),
                body: 0,
                clip: false,
            })
        }
        Spot::Clip(index) => blocks.filter(|block| block.clip).nth(index),
        Spot::Change(index) => {
            blocks.by_ref().filter(|block| block.clip).nth(index)?;
            blocks.next().filter(|block| !block.clip)
        }
    }
}

/// How many clips the text has.
pub fn clips(text: &str) -> usize {
    blocks(text).iter().filter(|block| block.clip).count()
}

/// Where a section starts, without the notes above it. For the whole sequence that is where
/// its look is.
pub fn place(text: &str, spot: Spot) -> Option<usize> {
    if spot == Spot::Whole {
        return setting(text, spot, "look").map(|(line, _)| line.start);
    }
    let block = find(text, spot)?;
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

/// Puts the transition of a shader in a gap between two clips. One that is there already gives
/// way to it, and only leaves its length and its notes.
pub fn lead(text: &str, gap: usize, shader: &str, seconds: f64) -> String {
    let Some(before) = gap.checked_sub(1) else {
        return text.to_string();
    };
    let spot = Spot::Change(before);
    let (Some(old), Some(start)) = (find(text, spot), place(text, spot)) else {
        let Some(next) = find(text, Spot::Clip(gap)) else {
            return text.to_string();
        };
        let at = next.range.start;
        let length = number(seconds);
        return format!(
            "{}[{shader}]\nseconds = {length}\n\n{}",
            &text[..at],
            &text[at..]
        );
    };
    let end = old.body.min(text.len());
    let header = text[start..end].trim_end();
    if header.trim_matches(['[', ']', ' ', '\t']).eq(shader) {
        return text.to_string();
    }
    let body = text.get(end..old.range.end).unwrap_or_default();
    // What the other shader is set to means nothing to this one.
    let kept = body
        .split_inclusive('\n')
        .filter(|line| {
            let name = line.split_once('=').map(|(name, _)| name.trim());
            line.trim_start().starts_with('#') || name.is_none_or(|name| name == "seconds")
        })
        .collect::<String>();
    let rest = &text[end + body.len()..];
    // The last line that was kept can have been followed by one that was not.
    let kept = match rest.starts_with('\n') {
        true => kept.trim_end_matches('\n'),
        false => &kept,
    };
    let between = &text[start + header.len()..end];
    // Without lines of its own the section ends with its name.
    let (between, rest) = match kept.is_empty() {
        true if !body.is_empty() => ("", rest),
        _ => (between, rest),
    };
    let text = format!("{}[{shader}]{between}{kept}{rest}", &text[..start]);
    match setting(&text, spot, "seconds") {
        Some(_) => text,
        None => set(&text, spot, "seconds", Some(&number(seconds))),
    }
}

/// Takes the transition after a clip out, which leaves a cut.
pub fn join(text: &str, index: usize) -> String {
    let Some(block) = find(text, Spot::Change(index)) else {
        return text.to_string();
    };
    let rest = text[block.range.end..].trim_start();
    format!("{}{rest}", &text[..block.range.start])
}

/// Sets a line of a section to a value, which is as it is written.
pub fn put(text: &str, spot: Spot, name: &str, value: &str) -> String {
    set(text, spot, name, Some(value))
}

/// Whether a section has a line for `name`.
pub fn has(text: &str, spot: Spot, name: &str) -> bool {
    setting(text, spot, name).is_some()
}

/// Gives a clip or the whole sequence a look, or takes the one it has. What was set of another
/// look goes with it.
pub fn dress(text: &str, spot: Spot, look: Option<&str>) -> String {
    let old = setting(text, spot, "look").map(|(_, value)| &text[value]);
    if old == look {
        return text.to_string();
    }
    set(&undress(text, spot, ""), spot, "look", look)
}

/// Takes out what is set of a look, of the shaders whose lines start with `key`.
pub fn undress(text: &str, spot: Spot, key: &str) -> String {
    let mut text = text.to_string();
    let own = |text: &str| {
        let block = find(text, spot)?;
        text.get(block.body..block.range.end)?
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .filter_map(|line| Some(line.split_once('=')?.0.trim()))
            .find(|name| of_look(name).is_some_and(|(of, _)| key.is_empty() || of == key))
            .map(str::to_string)
    };
    while let Some(name) = own(&text) {
        text = set(&text, spot, &name, None);
    }
    text
}

/// Has the transition after a clip take a number of seconds.
pub fn stretch(text: &str, index: usize, seconds: f64) -> String {
    set(text, Spot::Change(index), "seconds", Some(&number(seconds)))
}

/// Makes two clips of one, each with its look and the like, and a cut between them. The notes
/// stay with the first, and what leads to the next clip goes with the second. What the clip
/// sets of its look to move goes on in the second from where it is.
pub fn split(text: &str, index: usize, [first, second]: [Cut; 2]) -> String {
    let spot = Spot::Clip(index);
    let (Some(block), Some(start)) = (find(text, spot), place(text, spot)) else {
        return text.to_string();
    };
    let copy = text[start..block.range.end]
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let (before, after) = text.split_at(block.range.end);
    let text = format!("{before}\n\n{copy}{after}");
    let text = trim(&text, index + 1, Edge::Start, second);
    let text = trim(&text, index, Edge::End, first);
    let at = first.seconds / (first.seconds + second.seconds).max(f64::EPSILON);
    let text = each_value(&text, index + 1, |value| shader::cut_out(value, at..1.0));
    each_value(&text, index, |value| shader::cut_out(value, 0.0..at))
}

/// Has the points of the values that a clip sets stay where they are in the picture when one
/// of its edges was moved, and it is `now` seconds long and not `was`.
pub fn hold_points(text: &str, index: usize, edge: Edge, was: f64, now: f64) -> String {
    let left = now / was.max(f64::EPSILON);
    let part = match edge {
        Edge::Start => 1.0 - left..1.0,
        Edge::End => 0.0..left,
    };
    each_value(text, index, |value| {
        shader::trim_points(value, part.clone())
    })
}

/// Changes what a clip sets of its look, where `change` has something else for it.
fn each_value(text: &str, index: usize, change: impl Fn(&str) -> Option<String>) -> String {
    let spot = Spot::Clip(index);
    let names = find(text, spot)
        .and_then(|block| text.get(block.body..block.range.end))
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| Some(line.split_once('=')?.0.trim()))
        .filter(|name| of_look(name).is_some());
    let mut changed = text.to_string();
    for name in names {
        // A name that is there twice has its last line changed, and that once.
        let (Some((_, old)), Some((_, now))) =
            (setting(text, spot, name), setting(&changed, spot, name))
        else {
            continue;
        };
        if text[old.clone()] == changed[now]
            && let Some(value) = change(&text[old])
        {
            changed = put(&changed, spot, name, &value);
        }
    }
    changed
}

/// Writes where a clip starts and ends after one of its edges was moved.
pub fn trim(text: &str, index: usize, edge: Edge, cut: Cut) -> String {
    let spot = Spot::Clip(index);
    let set = |text: &str, name: &str, value: Option<f64>| {
        set(text, spot, name, value.map(number).as_deref())
    };
    let has = |name: &str| has(text, spot, name);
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

/// Where the last line of a section that sets `name` is, with its line break, and where its value.
fn setting(text: &str, spot: Spot, name: &str) -> Option<(Range<usize>, Range<usize>)> {
    let block = find(text, spot)?;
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

/// Sets a line of a section, or takes it out.
fn set(text: &str, spot: Spot, name: &str, value: Option<&str>) -> String {
    let mut text = text.to_string();
    match (setting(&text, spot, name), value) {
        (Some((_, place)), Some(value)) => text.replace_range(place, value),
        (Some((line, _)), None) => {
            let at = line.start;
            text.replace_range(line, "");
            // The last line above the sections leaves no more empty ones than there were.
            let alone = at == 0 || text[..at].ends_with("\n\n");
            if spot == Spot::Whole && alone && text[at..].starts_with('\n') {
                text.remove(at);
            }
        }
        (None, None) => {}
        (None, Some(value)) => {
            // `to` goes under `from`, a look under both, what is set of either a look or a
            // transition under that, and everything else right under the name.
            let above: &[&str] = match (spot, name) {
                (Spot::Clip(_), "to") => &["from"],
                (Spot::Clip(_), "look") => &["from", "to", "seconds"],
                (Spot::Whole, "look") => &["size", "rate"],
                (Spot::Clip(_) | Spot::Whole, name) if of_look(name).is_some() => &["look"],
                (Spot::Change(_), _) => &["seconds"],
                _ => &[],
            };
            let above = above
                .iter()
                .filter_map(|above| setting(&text, spot, above))
                .map(|(line, _)| line.end)
                .max();
            if spot == Spot::Whole && above.is_none() {
                // Above the first section and its notes, and under the notes on all of it.
                let first = blocks(&text).first().map(|block| block.range.start);
                let at = first.unwrap_or(text.len());
                text.insert_str(at, &format!("{name} = {value}\n\n"));
            } else if let Some(at) = above.or_else(|| find(&text, spot).map(|block| block.body)) {
                let line = format!("{name} = {value}\n");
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

/// A number of seconds as it is written by hand. Four digits are enough to tell a frame from
/// the one before it, which three are not for a third of a hundredth.
fn number(seconds: f64) -> String {
    let text = format!("{seconds:.4}");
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
        assert_eq!(trimmed, TEXT.replace("to = 4", "to = 3.0333"));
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
        assert_eq!(place(TEXT, Spot::Clip(0)), TEXT.find("[a.mp4]"));
        assert_eq!(place(TEXT, Spot::Clip(2)), TEXT.find("[c.mp4]"));
        assert_eq!(place("[a.mp4]", Spot::Clip(0)), Some(0));
        assert_eq!(place(TEXT, Spot::Clip(3)), None);
        // A transition goes by the clip before it.
        assert_eq!(place(TEXT, Spot::Change(0)), TEXT.find("[push]"));
        assert_eq!(place(TEXT, Spot::Change(1)), None);
        assert_eq!(place(TEXT, Spot::Change(2)), None);
    }

    #[test]
    fn a_transition_is_put_between_two_clips() {
        assert_eq!(
            lead(TEXT, 2, "fade", 1.0 / 3.0),
            TEXT.replace("[c.mp4]", "[fade]\nseconds = 0.3333\n\n[c.mp4]")
        );
        assert_eq!(
            lead("[a.mp4]\n[b.png]", 1, "wipe", 1.0),
            "[a.mp4]\n[wipe]\nseconds = 1\n\n[b.png]"
        );
        // Before the first clip and after the last there is no place for one.
        assert_eq!(lead(TEXT, 0, "wipe", 1.0), TEXT);
        assert_eq!(lead(TEXT, 3, "wipe", 1.0), TEXT);

        // Another takes the place of the one that is there, for as long.
        assert_eq!(lead(TEXT, 1, "wipe", 1.0), TEXT.replace("[push]", "[wipe]"));
        assert_eq!(lead(TEXT, 1, "push", 1.0), TEXT);
        let set = "[a.mp4]\n\n# Quick.\n[push]\nsmear = 1\n# Not less.\nseconds = 0.4\nangle = 3\n\n[b.png]\n";
        assert_eq!(
            lead(set, 1, "wipe", 1.0),
            "[a.mp4]\n\n# Quick.\n[wipe]\n# Not less.\nseconds = 0.4\n\n[b.png]\n"
        );
        for text in [
            "[a.mp4]\n\n[push]\n\n[b.png]\n",
            "[a.mp4]\n\n[push]\nsmear = 1\n\n[b.png]\n",
        ] {
            assert_eq!(
                lead(text, 1, "wipe", 1.0),
                "[a.mp4]\n\n[wipe]\nseconds = 1\n\n[b.png]\n"
            );
        }
    }

    #[test]
    fn a_transition_is_set_and_taken_out() {
        let change = Spot::Change(0);
        assert_eq!(
            stretch(TEXT, 0, 0.8),
            TEXT.replace("seconds = 0.5", "seconds = 0.8")
        );
        assert_eq!(
            put(TEXT, change, "smear", "0.2->1"),
            TEXT.replace("seconds = 0.5\n", "seconds = 0.5\nsmear = 0.2->1\n")
        );
        assert_eq!(
            put("[a.mp4]\n[push]\n[b.png]\n", change, "smear", "1"),
            "[a.mp4]\n[push]\nsmear = 1\n[b.png]\n"
        );
        assert!(has(TEXT, change, "seconds") && !has(TEXT, change, "smear"));
        assert_eq!(join(TEXT, 0), TEXT.replace("[push]\nseconds = 0.5\n\n", ""));
        assert_eq!(join(TEXT, 1), TEXT);
    }

    #[test]
    fn a_clip_is_cut_in_two() {
        let halves = split(TEXT, 0, [cut(1.0, 1.5), cut(2.5, 1.5)]);
        assert_eq!(
            halves,
            TEXT.replace(
                "to = 4\n# A note of its own.\n",
                "to = 2.5\n# A note of its own.\n\n[a.mp4]\nfrom = 2.5\nto = 4\n"
            )
        );
        // The end of the video is not written, and the look goes with both.
        assert!(
            split(TEXT, 2, [cut(0.0, 2.0), cut(2.0, 3.0)])
                .ends_with("[c.mp4]\nto = 2\nlook = dim\n\n[c.mp4]\nfrom = 2\nlook = dim\n")
        );
        let still = |seconds| Cut {
            still: true,
            ..cut(0.0, seconds)
        };
        assert_eq!(
            split(TEXT, 1, [still(1.0), still(2.0)]),
            TEXT.replace(
                "[b.png]\nseconds = 3\n",
                "[b.png]\nseconds = 1\n\n[b.png]\nseconds = 2\n"
            )
        );
        assert_eq!(
            split("[a.mp4]\nseconds = 3", 0, [cut(0.0, 1.0), cut(1.0, 2.0)]),
            "[a.mp4]\nseconds = 1\n\n[a.mp4]\nfrom = 1\nseconds = 2"
        );
    }

    #[test]
    fn values_that_move_keep_to_the_picture() {
        let text = "[a.mp4]\nto = 4\nlook = tv\n# crt.warp = 1->2\ncrt.warp = 0->1@50%->0\n\
                    grain.amount = 0.2->0.4\ncrt.lines = 5\n\n[b.png]\n";
        // A cut changes nothing that is seen.
        assert_eq!(
            split(text, 0, [cut(0.0, 1.0), cut(1.0, 3.0)]),
            "[a.mp4]\nto = 1\nlook = tv\n# crt.warp = 1->2\ncrt.warp = 0->0.5\n\
             grain.amount = 0.2->0.25\ncrt.lines = 5\n\n\
             [a.mp4]\nfrom = 1\nto = 4\nlook = tv\ncrt.warp = 0.5->1@33.333%->0\n\
             grain.amount = 0.25->0.4\ncrt.lines = 5\n\n[b.png]\n"
        );
        // A trim leaves the points on their frames, and the ends at the ends.
        assert_eq!(
            hold_points(text, 0, Edge::End, 4.0, 2.5),
            text.replace("1@50%", "1@80%")
        );
        assert_eq!(
            hold_points(text, 0, Edge::Start, 4.0, 3.0),
            text.replace("1@50%", "1@33.333%")
        );
        assert_eq!(
            hold_points(text, 0, Edge::End, 4.0, 1.0),
            text.replace("1@50%->", "")
        );
        assert_eq!(hold_points(text, 1, Edge::End, 4.0, 1.0), text);
    }

    #[test]
    fn a_clip_is_given_a_look_and_sets_it() {
        let look = |text: &str, index| {
            let (_, value) = setting(text, Spot::Clip(index), "look")?;
            Some(text[value].to_string())
        };
        let text = dress(TEXT, Spot::Clip(0), Some("printed tv"));
        assert!(text.contains("from = 1\nto = 4\nlook = printed tv\n# A note of its own.\n"));
        assert_eq!(dress(&text, Spot::Clip(0), None), TEXT);

        let set = put(&text, Spot::Clip(0), "crt.curvature", "0.3");
        let set = put(&set, Spot::Clip(0), "crt 2.glow", "1");
        let lines = "look = printed tv\ncrt 2.glow = 1\ncrt.curvature = 0.3\n# A note";
        assert!(set.contains(lines), "{set}");
        let again = put(&set, Spot::Clip(0), "crt.curvature", "0.4");
        assert_eq!(again, set.replace("0.3", "0.4"));

        // The same look again keeps what is set of it, and another does not.
        assert_eq!(dress(&set, Spot::Clip(0), Some("printed tv")), set);
        assert_eq!(
            dress(&set, Spot::Clip(0), Some("dim")),
            text.replace("printed tv", "dim")
        );
        assert_eq!(undress(&set, Spot::Clip(0), ""), text);
        let one = undress(&set, Spot::Clip(0), "crt");
        assert_eq!(one, set.replace("crt.curvature = 0.3\n", ""));

        // A file without a line break at its end, and a clip without a line of its own.
        let text = dress("[a.mp4]", Spot::Clip(0), Some("dim"));
        let set = put(&text, Spot::Clip(0), "dim.by", "1");
        assert_eq!(set, "[a.mp4]\nlook = dim\ndim.by = 1\n");
        assert_eq!(
            look(&dress(TEXT, Spot::Clip(1), Some("dim")), 1).as_deref(),
            Some("dim")
        );
        assert_eq!(dress(TEXT, Spot::Clip(9), Some("dim")), TEXT);

        // Both halves of a clip that is cut have it.
        let halves = split(&set, 0, [cut(0.0, 1.0), cut(1.0, 1.0)]);
        assert_eq!(halves.matches("look = dim\ndim.by = 1").count(), 2);
    }

    #[test]
    fn the_whole_sequence_is_given_a_look() {
        let whole = Spot::Whole;
        let text = dress(TEXT, whole, Some("dim"));
        assert_eq!(text, TEXT.replace("rate = 30\n", "rate = 30\nlook = dim\n"));
        let set = put(&text, whole, "dim.by", "0.3");
        assert!(
            set.contains("look = dim\ndim.by = 0.3\n\n# The sea."),
            "{set}"
        );
        assert_eq!(&set[place(&set, whole).unwrap()..][..10], "look = dim");
        assert!(has(&set, whole, "dim.by") && !has(&set, Spot::Clip(0), "dim.by"));
        assert_eq!(undress(&set, whole, "dim"), text);
        assert_eq!(dress(&set, whole, None), TEXT);
        // The clip with a look of the same name keeps what it has.
        let clip = put(TEXT, Spot::Clip(2), "dim.by", "1");
        assert_eq!(dress(&dress(&clip, whole, Some("dim")), whole, None), clip);

        // Notes on all of it stay above, and those of the first clip with the clip.
        for (before, after) in [
            ("# All.\n\n[a.mp4]\n", "# All.\n\nlook = dim\n\n[a.mp4]\n"),
            (
                "# The sea.\n[a.mp4]\n",
                "look = dim\n\n# The sea.\n[a.mp4]\n",
            ),
            ("[a.mp4]", "look = dim\n\n[a.mp4]"),
        ] {
            assert_eq!(dress(before, whole, Some("dim")), after);
            let set = put(after, whole, "dim.by", "1");
            assert_eq!(set, after.replace("= dim\n", "= dim\ndim.by = 1\n"));
            assert_eq!(dress(&set, whole, None), before);
        }
        // Moving the first clip leaves it where it is.
        assert!(shift(&text, 0, 3).starts_with("# About all of it.\nrate = 30\nlook = dim\n\n"));
    }
}
