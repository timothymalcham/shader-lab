//! The strip of clips under the preview of a sequence: where each clip is along it, and what
//! dragging there comes to. Drawing it and changing the text are done elsewhere.

/// Where the clips of a sequence are, in whole frames of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Frames per second.
    pub rate: f32,
    pub places: Vec<Place>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The first frame the clip is in, and how many it is in.
    pub start: u32,
    pub frames: u32,
    /// How many of them the next clip is in too, during the transition to it.
    pub overlap: u32,
    /// Where in its video the clip starts and how long it is, in seconds.
    pub from: f64,
    pub seconds: f64,
    /// How long the whole video is. `None` for a still, which can be as long as it likes.
    pub whole: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Start,
    End,
}

/// Something in the strip that can be taken hold of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    Clip(usize),
    /// A transition, counted by the clip before it.
    Change(usize),
    /// What is of all of it, over the clips.
    Whole,
}

/// What of its file a clip shows after a trim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub from: f64,
    pub seconds: f64,
    pub still: bool,
    /// Whether it ends where its video does.
    pub to_the_end: bool,
}

impl Place {
    fn end(&self) -> u32 {
        self.start + self.frames
    }
}

impl Layout {
    /// How many frames the sequence has.
    pub fn frames(&self) -> u32 {
        self.places.iter().map(Place::end).max().unwrap_or(0).max(1)
    }

    /// The frames of the transition after a clip, up to the first that is not in it.
    pub fn change(&self, index: usize) -> Option<(u32, u32)> {
        let (place, after) = (self.places.get(index)?, self.places.get(index + 1)?);
        (place.overlap > 0).then(|| (after.start, place.end()))
    }

    /// The frames that only this clip is in, up to the first that is not one. There are none
    /// of a clip that its transitions take all of.
    pub fn own(&self, index: usize) -> Option<(u32, u32)> {
        let place = self.places.get(index)?;
        let start = place.start + self.overlap_before(index);
        let end = place.end().saturating_sub(place.overlap);
        (start < end).then_some((start, end))
    }

    /// The clip that is nearest to a place along the strip, given in frames. Each has half of
    /// the transitions beside it.
    pub fn clip_at(&self, at: f64) -> Option<usize> {
        let starts = |index: usize| {
            let middle = f64::from(self.overlap_before(index)) / 2.0;
            f64::from(self.places[index].start) + middle
        };
        (0..self.places.len())
            .rev()
            .find(|index| *index == 0 || starts(*index) <= at)
    }

    /// The time of the frame halfway through what only a clip is in.
    pub fn middle(&self, index: usize) -> f64 {
        let (start, end) = self.own(index).unwrap_or_else(|| {
            let start = self.places.get(index).map_or(0, |place| place.start);
            (start, start)
        });
        f64::from(start + (end - start) / 2) / f64::from(self.rate)
    }

    /// Whether only this clip is on screen at a time.
    pub fn is_alone(&self, index: usize, time: f64) -> bool {
        let frame = (time * f64::from(self.rate)).round() as u32;
        self.own(index)
            .is_some_and(|(start, end)| (start..end).contains(&frame))
    }

    /// What is at a place along the strip, given in frames, and its edge if that is within
    /// `reach`. Clips and transitions lie side by side, and each edge is taken from its own
    /// side.
    pub fn at(&self, at: f64, reach: f64) -> Option<(Spot, Option<Edge>)> {
        let edge = |(start, end): (u32, u32)| {
            let (start, end) = (f64::from(start), f64::from(end));
            // Some of a short one is left to take hold of the whole by.
            let reach = reach.min((end - start) / 4.0);
            match at {
                _ if at < start || at >= end => None,
                _ if at - start <= reach => Some(Some(Edge::Start)),
                _ if end - at <= reach => Some(Some(Edge::End)),
                _ => Some(None),
            }
        };
        // One that is longer than its clips is an error, and is there to be made shorter.
        let changes = (0..self.places.len())
            .find_map(|index| Some((Spot::Change(index), edge(self.change(index)?)?)));
        let clips = || {
            (0..self.places.len())
                .find_map(|index| Some((Spot::Clip(index), edge(self.own(index)?)?)))
        };
        // The two ends can be reached from beyond them, where nothing else is.
        let ends = || {
            let (last, end) = (self.places.len().checked_sub(1)?, f64::from(self.frames()));
            match at {
                _ if at < 0.0 && at >= -reach => Some((Spot::Clip(0), Some(Edge::Start))),
                _ if at >= end && at - end <= reach => Some((Spot::Clip(last), Some(Edge::End))),
                _ => None,
            }
        };
        changes.or_else(clips).or_else(ends)
    }

    /// The gap between clips that is nearest to a place along the strip, counted by the clip
    /// after it.
    pub fn gap(&self, at: f64) -> usize {
        self.places
            .iter()
            .filter(|place| f64::from(place.start) + f64::from(place.frames) / 2.0 < at)
            .count()
    }

    /// Where a gap is, in frames: in the middle of a transition.
    pub fn gap_at(&self, gap: usize) -> f64 {
        match (
            gap.checked_sub(1).and_then(|at| self.places.get(at)),
            self.places.get(gap),
        ) {
            (_, None) => f64::from(self.frames()),
            (None, _) => 0.0,
            (Some(before), Some(after)) => f64::from(after.start) + f64::from(before.overlap) / 2.0,
        }
    }

    /// The gap for a transition that is nearest to a place along the strip. It has a clip on
    /// either side, with frames to spare for one.
    pub fn joint(&self, at: f64) -> Option<usize> {
        let far = |gap: usize| (self.gap_at(gap) - at).abs();
        (1..self.places.len())
            .filter(|gap| self.room(gap - 1) > 0)
            .min_by(|one, other| far(*one).total_cmp(&far(*other)))
    }

    /// The most frames that the transition after a clip can have.
    fn room(&self, index: usize) -> u32 {
        let (Some(before), Some(after)) = (self.places.get(index), self.places.get(index + 1))
        else {
            return 0;
        };
        let before = before.frames.saturating_sub(self.overlap_before(index));
        before.min(after.frames.saturating_sub(after.overlap))
    }

    /// How many seconds a new transition in a gap takes, which are `own` where that leaves the
    /// clips beside it something to themselves.
    pub fn change_seconds(&self, gap: usize, own: f64) -> f64 {
        let half = (self.room(gap.saturating_sub(1)) / 2).max(1);
        own.min(f64::from(half) / f64::from(self.rate))
    }

    /// How many seconds the transition after a clip takes with an edge moved by a number of
    /// seconds, to the right if positive. `None` is no change.
    pub fn stretch(&self, index: usize, edge: Edge, by: f64) -> Option<f64> {
        let rate = f64::from(self.rate);
        let now = self.places.get(index)?.overlap;
        let longer = match edge {
            Edge::Start => -by,
            Edge::End => by,
        };
        let frames = (f64::from(now) + longer * rate)
            .round()
            .clamp(1.0, f64::from(self.room(index).max(1)));
        (frames != f64::from(now)).then_some(frames / rate)
    }

    /// The clip that is in two pieces when it is cut before the frame at a time, and what
    /// each of them shows. `None` during a transition, which takes a whole clip on each side,
    /// and where one clip already ends and another starts.
    pub fn cut(&self, time: f64) -> Option<(usize, [Cut; 2])> {
        let rate = f64::from(self.rate);
        let frame = (time * rate).round() as u32;
        let index = (0..self.places.len()).find(|index| {
            let place = &self.places[*index];
            let start = place.start + self.overlap_before(*index);
            (start..=place.end().saturating_sub(place.overlap)).contains(&frame)
                && (place.start + 1..place.end()).contains(&frame)
        })?;
        let place = &self.places[index];
        let first = f64::from(frame - place.start) / rate;
        let still = place.whole.is_none();
        let piece = |from: f64, seconds: f64| Cut {
            from: if still { 0.0 } else { from },
            seconds,
            still,
            to_the_end: false,
        };
        Some((
            index,
            [
                piece(place.from, first),
                piece(place.from + first, place.seconds - first),
            ],
        ))
    }

    /// Whether two clips are on screen at a time.
    pub fn is_during_change(&self, time: f64) -> bool {
        let frame = (time * f64::from(self.rate)).round() as u32;
        (0..self.places.len())
            .filter_map(|index| self.change(index))
            .any(|(start, end)| (start..end).contains(&frame))
    }

    /// How many frames of a clip are part of the transition before it.
    fn overlap_before(&self, index: usize) -> u32 {
        index
            .checked_sub(1)
            .map_or(0, |before| self.places[before].overlap)
    }

    /// What a clip shows with an edge moved by a number of seconds, to the right if positive.
    /// It keeps to whole frames, to the video, and to being as long as its transitions take.
    /// `None` is no change.
    pub fn trim(&self, index: usize, edge: Edge, by: f64) -> Option<Cut> {
        let place = self.places.get(index)?;
        let rate = f64::from(self.rate);
        let (longer, room) = match edge {
            Edge::Start => (-by, place.whole.map(|_| place.from + place.seconds)),
            Edge::End => (by, place.whole.map(|whole| whole - place.from)),
        };
        // The last frame can be cut short by the end of the video.
        let most = room.map_or(f64::MAX, |room| (room * rate - 0.01).ceil().max(1.0));
        let least = f64::from((self.overlap_before(index) + place.overlap).max(1)).min(most);
        let frames = ((place.seconds + longer) * rate).round().clamp(least, most);
        if frames == f64::from(place.frames) {
            return None;
        }
        let seconds = room.map_or(frames / rate, |room| (frames / rate).min(room));
        let from = match (edge, place.whole) {
            (Edge::Start, Some(_)) => (place.from + place.seconds - seconds).max(0.0),
            _ => place.from,
        };
        Some(Cut {
            from,
            seconds,
            still: place.whole.is_none(),
            to_the_end: place
                .whole
                .is_some_and(|whole| from + seconds > whole - 0.5 / rate),
        })
    }

    /// The time of the frame to look at while an edge is moved: the first or the last one that
    /// the clip has for itself.
    pub fn time_at(&self, index: usize, edge: Edge) -> f64 {
        let Some(place) = self.places.get(index) else {
            return 0.0;
        };
        let last = place.end().saturating_sub(1);
        let frame = match edge {
            Edge::Start => (place.start + self.overlap_before(index)).min(last),
            Edge::End => last.saturating_sub(place.overlap).max(place.start),
        };
        f64::from(frame) / f64::from(self.rate)
    }

    /// The same clips with the transition after one of them so many seconds long. What comes
    /// after the two clips beside it is left where it was.
    pub fn with_change(&self, index: usize, seconds: f64) -> Self {
        let mut layout = self.clone();
        let frames = ((seconds * f64::from(self.rate)).round() as u32).max(1);
        if index + 1 < layout.places.len() {
            layout.places[index].overlap = frames;
            layout.places[index + 1].start = layout.places[index].end().saturating_sub(frames);
        }
        layout
    }

    /// The time of the frame halfway through the transition after a clip.
    pub fn halfway(&self, index: usize) -> f64 {
        let (start, end) = self.change(index).unwrap_or_default();
        f64::from(start + (end - start) / 2) / f64::from(self.rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three clips at 10 frames a second: seconds 1 to 4 of a video of 6, a still of 2 s that
    /// starts half a second before the first ends, and a whole video of 3 s after a cut.
    fn layout() -> Layout {
        let place = |start, frames, overlap, from, whole| Place {
            start,
            frames,
            overlap,
            from,
            seconds: f64::from(frames) / 10.0,
            whole,
        };
        Layout {
            rate: 10.0,
            places: vec![
                place(0, 30, 5, 1.0, Some(6.0)),
                place(25, 20, 0, 0.0, None),
                place(45, 30, 0, 0.0, Some(3.0)),
            ],
        }
    }

    #[test]
    fn an_edge_is_taken_from_its_own_side() {
        use Edge::{End, Start};
        use Spot::{Change, Clip};
        let layout = layout();
        assert_eq!(layout.frames(), 75);
        assert_eq!(layout.at(10.0, 2.0), Some((Clip(0), None)));
        assert_eq!(layout.at(1.0, 2.0), Some((Clip(0), Some(Start))));
        // At the cut.
        assert_eq!(layout.at(44.5, 2.0), Some((Clip(1), Some(End))));
        assert_eq!(layout.at(45.5, 2.0), Some((Clip(2), Some(Start))));
        // On either side of both ends of the transition.
        assert_eq!(layout.at(24.5, 2.0), Some((Clip(0), Some(End))));
        assert_eq!(layout.at(25.5, 2.0), Some((Change(0), Some(Start))));
        assert_eq!(layout.at(27.5, 2.0), Some((Change(0), None)));
        assert_eq!(layout.at(29.5, 2.0), Some((Change(0), Some(End))));
        assert_eq!(layout.at(30.5, 2.0), Some((Clip(1), Some(Start))));
        // The end of all is within reach from beyond it, and nothing else is there.
        assert_eq!(layout.at(76.0, 2.0), Some((Clip(2), Some(End))));
        assert_eq!(layout.at(-1.0, 2.0), Some((Clip(0), Some(Start))));
        assert_eq!(layout.at(80.0, 2.0), None);
    }

    #[test]
    fn a_short_clip_can_still_be_moved() {
        let mut layout = layout();
        layout.places.truncate(1);
        layout.places[0].frames = 4;
        layout.places[0].overlap = 0;
        assert_eq!(layout.at(2.0, 10.0), Some((Spot::Clip(0), None)));
        assert_eq!(
            layout.at(0.5, 10.0),
            Some((Spot::Clip(0), Some(Edge::Start)))
        );
    }

    #[test]
    fn a_transition_takes_what_its_clips_can_spare() {
        let mut layout = layout();
        let stretch = |layout: &Layout, edge, by| layout.stretch(0, edge, by);
        assert_eq!(stretch(&layout, Edge::Start, -0.32), Some(0.8));
        assert_eq!(stretch(&layout, Edge::End, -0.2), Some(0.3));
        assert_eq!(stretch(&layout, Edge::End, 0.04), None);
        // Not longer than a clip beside it, or shorter than a frame.
        assert_eq!(stretch(&layout, Edge::End, 9.0), Some(2.0));
        assert_eq!(stretch(&layout, Edge::Start, 9.0), Some(0.1));
        assert_eq!(layout.halfway(0), 2.7);
        assert_eq!(layout.with_change(0, 1.0).change(0), Some((20, 30)));

        // One can go at either gap between clips, and not at the ends.
        assert_eq!(layout.joint(0.0), Some(1));
        assert_eq!(layout.joint(44.0), Some(2));
        assert_eq!(layout.joint(75.0), Some(2));
        // The still has 1.5 s left beside the transition before it.
        assert_eq!(layout.change_seconds(2, 0.5), 0.5);
        assert_eq!(layout.change_seconds(2, 1.0), 0.7);
        // With nothing left there is no place for another.
        layout.places[0].overlap = 20;
        layout.places[1].start = 10;
        assert_eq!(layout.joint(75.0), Some(1));
        assert_eq!(layout.own(1), None);
        // One that is too long can be made to fit.
        layout.places[0].overlap = 25;
        layout.places[1].start = 5;
        assert_eq!(stretch(&layout, Edge::End, -0.1), Some(2.0));
        layout.places.truncate(1);
        assert_eq!(layout.joint(0.0), None);
    }

    #[test]
    fn a_clip_is_cut_where_it_is_alone() {
        let layout = layout();
        let pieces = |time| {
            let (index, cuts) = layout.cut(time)?;
            let round = |value: f64| (value * 1000.0).round() / 1000.0;
            Some((index, cuts.map(|cut| (round(cut.from), round(cut.seconds)))))
        };
        assert_eq!(pieces(1.2), Some((0, [(1.0, 1.2), (2.2, 1.8)])));
        assert_eq!(pieces(3.5), Some((1, [(0.0, 1.0), (0.0, 1.0)])));
        assert_eq!(pieces(4.6), Some((2, [(0.0, 0.1), (0.1, 2.9)])));
        // Not where there is a cut, nor inside of the transition, but on either side of it.
        assert_eq!(pieces(0.0), None);
        assert_eq!(pieces(4.5), None);
        assert_eq!(pieces(2.7), None);
        assert_eq!(pieces(2.5), Some((0, [(1.0, 2.5), (3.5, 0.5)])));
        assert_eq!(pieces(3.0), Some((1, [(0.0, 0.5), (0.0, 1.5)])));
        assert_eq!(pieces(7.5), None);
    }

    #[test]
    fn gaps_are_between_the_middles_of_clips() {
        let layout = layout();
        let gaps = [0.0, 14.0, 16.0, 34.0, 36.0, 59.0, 61.0].map(|at| layout.gap(at));
        assert_eq!(gaps, [0, 0, 1, 1, 2, 2, 3]);
        assert_eq!(
            [0, 1, 2, 3].map(|gap| layout.gap_at(gap)),
            [0.0, 27.5, 45.0, 75.0]
        );
    }

    #[test]
    fn a_trim_keeps_to_what_there_is() {
        let layout = layout();
        let trim = |index, edge, by| {
            let cut = layout.trim(index, edge, by)?;
            let round = |value: f64| (value * 1000.0).round() / 1000.0;
            Some((round(cut.from), round(cut.seconds), cut.to_the_end))
        };
        assert_eq!(trim(0, Edge::Start, 0.52), Some((1.5, 2.5, false)));
        assert_eq!(trim(0, Edge::End, -1.0), Some((1.0, 2.0, false)));
        assert_eq!(trim(0, Edge::End, 0.04), None);
        // Not past either end of the video.
        assert_eq!(trim(0, Edge::Start, -9.0), Some((0.0, 4.0, false)));
        assert_eq!(trim(0, Edge::End, 9.0), Some((1.0, 5.0, true)));
        assert_eq!(trim(2, Edge::Start, -1.0), None);
        assert_eq!(trim(2, Edge::End, 1.0), None);
        // Not shorter than its transition, or than a frame.
        assert_eq!(trim(0, Edge::End, -9.0), Some((1.0, 0.5, false)));
        assert_eq!(trim(1, Edge::Start, 9.0), Some((0.0, 0.5, false)));
        assert_eq!(trim(2, Edge::Start, 9.0), Some((2.9, 0.1, true)));
        // A still can be of any length, from either side.
        assert_eq!(trim(1, Edge::Start, -10.0), Some((0.0, 12.0, false)));
        assert!(layout.trim(1, Edge::End, 1.0).unwrap().still);
    }

    #[test]
    fn the_frame_at_an_edge_is_the_clips_own() {
        let layout = layout();
        assert_eq!(layout.time_at(0, Edge::Start), 0.0);
        assert_eq!(layout.time_at(0, Edge::End), 2.4);
        assert_eq!(layout.time_at(1, Edge::Start), 3.0);
        assert_eq!(layout.time_at(1, Edge::End), 4.4);
        assert_eq!(layout.time_at(2, Edge::Start), 4.5);
    }

    #[test]
    fn a_look_goes_to_the_clip_under_it() {
        // The first two share frames 25 to 30, and the last starts at 45.
        let layout = layout();
        let at = [
            (-3.0, 0),
            (27.0, 0),
            (28.0, 1),
            (44.0, 1),
            (45.0, 2),
            (99.0, 2),
        ];
        for (at, clip) in at {
            assert_eq!(layout.clip_at(at), Some(clip), "{at}");
        }
        assert_eq!(layout.middle(0), 1.2);
        assert!(layout.is_alone(0, 2.4) && !layout.is_alone(0, 2.5));
        assert!(layout.is_alone(1, 3.0) && !layout.is_alone(1, 4.5));
        let none = Layout {
            places: Vec::new(),
            ..layout
        };
        assert_eq!(none.clip_at(0.0), None);
    }
}
