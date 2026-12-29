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

    /// The clip at a place along the strip, given in frames, and its edge if that is within
    /// `reach`. At a cut the two edges are in one place, and each is taken from its own side.
    pub fn at(&self, at: f64, reach: f64) -> Option<(usize, Option<Edge>)> {
        let mut nearest: Option<(f64, usize, Edge)> = None;
        for (index, place) in self.places.iter().enumerate() {
            // Some of a short clip is left to move it by.
            let reach = reach.min(f64::from(place.frames) / 4.0);
            let (start, end) = (f64::from(place.start), f64::from(place.end()));
            // Outside of the clip only where no other clip begins or ends.
            let others = |edge: u32| {
                self.places.iter().enumerate().any(|(other, place)| {
                    other != index && (place.start == edge || place.end() == edge)
                })
            };
            for (edge, away, shared) in [
                (Edge::Start, at - start, others(place.start)),
                (Edge::End, end - at, others(place.end())),
            ] {
                let far = away.abs();
                if far <= reach
                    && (away >= 0.0 || !shared)
                    && nearest.is_none_or(|(nearest, ..)| far < nearest)
                {
                    nearest = Some((far, index, edge));
                }
            }
        }
        if let Some((_, index, edge)) = nearest {
            return Some((index, Some(edge)));
        }
        // Half of a transition is each clip's. One that is longer than its clip is an error,
        // and leaves the clip to be taken hold of all the same.
        let holds = |place: &Place| at >= f64::from(place.start) && at < f64::from(place.end());
        let index = self
            .places
            .iter()
            .position(|place| {
                holds(place) && at < f64::from(place.end()) - f64::from(place.overlap) / 2.0
            })
            .or_else(|| self.places.iter().rposition(holds))?;
        Some((index, None))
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
        let layout = layout();
        assert_eq!(layout.frames(), 75);
        assert_eq!(layout.at(10.0, 2.0), Some((0, None)));
        assert_eq!(layout.at(1.0, 2.0), Some((0, Some(Edge::Start))));
        // At the cut.
        assert_eq!(layout.at(44.5, 2.0), Some((1, Some(Edge::End))));
        assert_eq!(layout.at(45.5, 2.0), Some((2, Some(Edge::Start))));
        // The clips of a transition end and begin at its other side.
        assert_eq!(layout.at(24.5, 2.0), Some((1, Some(Edge::Start))));
        assert_eq!(layout.at(30.5, 2.0), Some((0, Some(Edge::End))));
        assert_eq!(layout.at(27.2, 1.0), Some((0, None)));
        assert_eq!(layout.at(27.8, 1.0), Some((1, None)));
        // The end of all is within reach from beyond it, and nothing else is there.
        assert_eq!(layout.at(76.0, 2.0), Some((2, Some(Edge::End))));
        assert_eq!(layout.at(80.0, 2.0), None);
    }

    #[test]
    fn a_short_clip_can_still_be_moved() {
        let mut layout = layout();
        layout.places.truncate(1);
        layout.places[0].frames = 4;
        assert_eq!(layout.at(2.0, 10.0), Some((0, None)));
        assert_eq!(layout.at(0.5, 10.0), Some((0, Some(Edge::Start))));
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
}
