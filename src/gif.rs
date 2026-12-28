//! Animated GIF files, which loop forever and hold no sound.
//!
//! A GIF has at most 256 colors. They are picked once, from every frame of the file, and
//! each frame is then drawn with a pattern of those colors that looks like the colors it
//! had from a little way off. So the frames have to be seen twice: they are kept in a
//! file of their own until the last of them is there.
//!
//! A frame after the first holds only the rectangle that is not as the frame before left
//! it. The pixels in it that are as they were can be see-through, which takes next to no
//! room where there are many together, and more than their colors would where they are
//! scattered. So a frame is packed both ways, and the smaller is written.

use ::gif::{DisposalMethod, Encoder, Frame, Repeat};
use anyhow::{Context as _, Result, ensure};
use std::{
    borrow::Cow,
    fs::File,
    io::{BufReader, BufWriter, Read as _, Seek as _, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

/// The most frames a second a file gets. More makes a large file larger for little to see.
const MAX_FRAME_RATE: f32 = 20.0;
/// The most colors a GIF can hold, less the one that stands for a see-through pixel.
const COLORS: usize = 255;
/// How many times the picked colors are moved to the middle of the colors they stand for.
const REFINEMENTS: usize = 4;
/// How much being off from the color wanted counts against a way to draw a pixel, where the
/// grain of a pattern of two colors counts as one. The eye blends a fine pattern, so being
/// off counts for more.
const OFF: i64 = 6;

/// The order in which the pixels of a square of eight by eight take the second color of a
/// pattern as there is to be more of it: spread as evenly as can be at every amount.
const PATTERN: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

pub struct Gif {
    file: Option<File>,
    width: u32,
    height: u32,
    /// One frame in this many is kept.
    every: u32,
    /// How many of the kept frames play in a second.
    frame_rate: f64,
    offered: u32,
    kept: u32,
    held: Held,
    counted: Counted,
}

impl Gif {
    /// Starts a file at `path` for frames that come `frame_rate` to the second. It keeps
    /// every frame, every second frame, or as few as it takes to stay at a rate GIFs play
    /// well.
    pub fn create(path: &Path, width: u32, height: u32, frame_rate: f32) -> Result<Self> {
        ensure!(
            width <= u32::from(u16::MAX) && height <= u32::from(u16::MAX),
            "a GIF cannot be that large"
        );
        let frame_rate = frame_rate.max(1.0);
        let every = (frame_rate / MAX_FRAME_RATE).ceil().max(1.0) as u32;
        let file = File::create_new(path).context("the file cannot be written")?;
        Ok(Self {
            file: Some(file),
            width,
            height,
            every,
            frame_rate: f64::from(frame_rate) / f64::from(every),
            offered: 0,
            kept: 0,
            held: Held::create()?,
            counted: Counted::default(),
        })
    }

    /// Offers the next frame, as tightly packed RGBA rows.
    pub fn append(&mut self, rgba: &[u8]) -> Result<()> {
        ensure!(
            rgba.len() == (self.width * self.height * 4) as usize,
            "a frame is not the size of the file"
        );
        let keep = self.offered.is_multiple_of(self.every);
        self.offered += 1;
        if !keep {
            return Ok(());
        }
        self.kept += 1;
        let rgb = rgba
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
            .collect::<Vec<_>>();
        self.counted.count(&rgb);
        self.held.frames.write_all(&rgb)?;
        Ok(())
    }

    /// Writes the file from the frames it was offered. `goes_on` is told how far along
    /// that is, from 0 to 1, and stops it by returning `false`. Returns whether the file
    /// was written to its end.
    pub fn finish(&mut self, mut goes_on: impl FnMut(f32) -> bool) -> Result<bool> {
        let file = self.file.take().context("the file is already written")?;
        let palette = self.counted.palette();
        let mut nearest = Nearest::new(&palette);
        // One more than the colors there are stands for a pixel that is left as it was.
        let unchanged = palette.len() as u8;
        let (width, height) = (self.width as usize, self.height as usize);
        let mut encoder = Encoder::new(
            BufWriter::new(file),
            self.width as u16,
            self.height as u16,
            &palette
                .iter()
                .chain([&[0; 3]])
                .flatten()
                .copied()
                .collect::<Vec<_>>(),
        )?;
        encoder.set_repeat(Repeat::Infinite)?;

        self.held.frames.flush()?;
        let mut frames = BufReader::new(self.held.frames.get_mut());
        frames.rewind()?;
        let mut rgb = vec![0; width * height * 3];
        let mut indices = vec![0; width * height];
        // What the frames so far have left on screen.
        let mut shown = Vec::new();
        // A GIF counts time in hundredths of a second. Each frame takes up what the
        // frames before it left over, so that the whole plays at the right speed.
        let starts = |frame: u32| (f64::from(frame) * 100.0 / self.frame_rate).round() as u32;
        for frame in 0..self.kept {
            if !goes_on(frame as f32 / self.kept as f32) {
                return Ok(false);
            }
            frames.read_exact(&mut rgb)?;
            for (y, (row, indices)) in rgb
                .chunks_exact(width * 3)
                .zip(indices.chunks_exact_mut(width))
                .enumerate()
            {
                for (x, (pixel, index)) in row.chunks_exact(3).zip(indices).enumerate() {
                    let level = i64::from(PATTERN[y % 8][x % 8]);
                    *index = nearest.patterned([pixel[0], pixel[1], pixel[2]], level);
                }
            }
            let delay = (starts(frame + 1) - starts(frame)).max(2) as u16;
            let mut ways = match frame {
                0 => vec![Frame {
                    delay,
                    width: self.width as u16,
                    height: self.height as u16,
                    buffer: Cow::Borrowed(&indices),
                    ..Default::default()
                }],
                _ => changed(&shown, &indices, width, unchanged, delay),
            };
            ways.iter_mut().for_each(Frame::make_lzw_pre_encoded);
            let smallest = ways
                .iter()
                .min_by_key(|way| way.buffer.len())
                .context("a frame has no way to be written")?;
            encoder.write_lzw_pre_encoded_frame(smallest)?;
            drop(ways);
            shown.clone_from(&indices);
        }
        encoder.into_inner()?.flush()?;
        Ok(true)
    }
}

/// The ways to write the part of a frame that is not as the frames before it left the
/// screen: the smallest rectangle that holds every pixel that is another color now, with
/// the pixels in it that are not either marked `unchanged` or given their colors again.
fn changed(
    shown: &[u8],
    frame: &[u8],
    width: usize,
    unchanged: u8,
    delay: u16,
) -> Vec<Frame<'static>> {
    let differs = |x: usize, y: usize| shown[y * width + x] != frame[y * width + x];
    let rows = shown.len() / width;
    let across = |y: usize| (0..width).filter(move |&x| differs(x, y));
    let top = (0..rows).find(|&y| across(y).next().is_some());
    // A frame the same as the last still takes its time: as one pixel left as it was.
    let Some(top) = top else {
        return vec![Frame {
            delay,
            dispose: DisposalMethod::Keep,
            transparent: Some(unchanged),
            width: 1,
            height: 1,
            buffer: Cow::Owned(vec![unchanged]),
            ..Default::default()
        }];
    };
    let bottom = (top..rows)
        .rfind(|&y| across(y).next().is_some())
        .unwrap_or(top);
    let left = (top..=bottom)
        .filter_map(|y| across(y).next())
        .min()
        .unwrap_or(0);
    let right = (top..=bottom)
        .filter_map(|y| across(y).last())
        .max()
        .unwrap_or(left);
    let part = |transparent: Option<u8>| Frame {
        delay,
        dispose: DisposalMethod::Keep,
        transparent,
        left: left as u16,
        top: top as u16,
        width: (right - left + 1) as u16,
        height: (bottom - top + 1) as u16,
        buffer: (top..=bottom)
            .flat_map(|y| (left..=right).map(move |x| (x, y)))
            .map(|(x, y)| match transparent {
                Some(unchanged) if !differs(x, y) => unchanged,
                _ => frame[y * width + x],
            })
            .collect(),
        ..Default::default()
    };
    vec![part(Some(unchanged)), part(None)]
}

/// A file of frames, one after the other as tightly packed RGB rows, that is gone when
/// this is.
struct Held {
    path: PathBuf,
    frames: BufWriter<File>,
}

impl Held {
    fn create() -> Result<Self> {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "shader-lab-frames-{}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::remove_file(&path).ok();
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .context("the frames cannot be kept until the file is written")?;
        Ok(Self {
            path,
            frames: BufWriter::new(file),
        })
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        std::fs::remove_file(&self.path).ok();
    }
}

/// How much there is of each color in the frames so far. Colors that are alike are
/// counted together: there are 64 steps of each of red, green and blue.
struct Counted {
    /// For each group of colors, how many pixels had one, and the sums of their red,
    /// green and blue.
    groups: Vec<[u64; 4]>,
}

impl Default for Counted {
    fn default() -> Self {
        Self {
            groups: vec![[0; 4]; 1 << 18],
        }
    }
}

impl Counted {
    fn count(&mut self, rgb: &[u8]) {
        for pixel in rgb.chunks_exact(3) {
            let group = usize::from(pixel[0] >> 2) << 12
                | usize::from(pixel[1] >> 2) << 6
                | usize::from(pixel[2] >> 2);
            let group = &mut self.groups[group];
            group[0] += 1;
            for channel in 0..3 {
                group[channel + 1] += u64::from(pixel[channel]);
            }
        }
    }

    /// Picks the colors that stand for all that were counted, as red, green and blue.
    fn palette(&self) -> Vec<[u8; 3]> {
        // Each group of colors that was seen, as the mean of its colors and their number.
        let mut points = self
            .groups
            .iter()
            .filter(|group| group[0] > 0)
            .map(|group| {
                let count = group[0] as f64;
                let mean = [1, 2, 3].map(|channel| (group[channel] as f64 / count) as f32);
                (mean, count as f32)
            })
            .collect::<Vec<_>>();
        if points.is_empty() {
            return vec![[0; 3]];
        }

        // The colors are halved again and again, each time those that are spread furthest,
        // across the channel they are spread furthest in and at its mean.
        struct Part {
            from: usize,
            to: usize,
            mean: [f32; 3],
            /// The channel its colors are spread furthest in, and how far.
            spread: (usize, f32),
        }
        let part = |points: &[([f32; 3], f32)], from: usize, to: usize| {
            let weight = points[from..to].iter().map(|point| point.1).sum::<f32>();
            let mean = [0, 1, 2].map(|channel| {
                points[from..to]
                    .iter()
                    .map(|(color, count)| color[channel] * count)
                    .sum::<f32>()
                    / weight
            });
            let spread = [0, 1, 2]
                .map(|channel| {
                    points[from..to]
                        .iter()
                        .map(|(color, count)| (color[channel] - mean[channel]).powi(2) * count)
                        .sum::<f32>()
                })
                .into_iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            Part {
                from,
                to,
                mean,
                spread,
            }
        };
        let mut parts = vec![part(&points, 0, points.len())];
        while parts.len() < COLORS {
            let Some((widest, _)) = parts
                .iter()
                .enumerate()
                .filter(|(_, part)| part.to - part.from > 1 && part.spread.1 > 0.0)
                .max_by(|a, b| a.1.spread.1.total_cmp(&b.1.spread.1))
            else {
                break;
            };
            let Part {
                from,
                to,
                mean,
                spread: (channel, _),
            } = parts.swap_remove(widest);
            points[from..to].sort_unstable_by(|a, b| a.0[channel].total_cmp(&b.0[channel]));
            let middle = from
                + points[from..to]
                    .partition_point(|point| point.0[channel] <= mean[channel])
                    .clamp(1, to - from - 1);
            parts.push(part(&points, from, middle));
            parts.push(part(&points, middle, to));
        }
        let mut colors = parts.iter().map(|part| part.mean).collect::<Vec<_>>();

        // Each picked color is then moved to the mean of the colors it is the nearest to.
        for _ in 0..REFINEMENTS {
            let mut sums = vec![[0.0f64; 4]; colors.len()];
            for (color, count) in &points {
                let nearest = (0..colors.len())
                    .min_by(|&a, &b| {
                        let distance = |picked: [f32; 3]| {
                            (0..3)
                                .map(|channel| (picked[channel] - color[channel]).powi(2))
                                .sum::<f32>()
                        };
                        distance(colors[a]).total_cmp(&distance(colors[b]))
                    })
                    .unwrap();
                sums[nearest][3] += f64::from(*count);
                for channel in 0..3 {
                    sums[nearest][channel] += f64::from(color[channel] * count);
                }
            }
            for (color, sum) in colors.iter_mut().zip(sums) {
                if sum[3] > 0.0 {
                    *color = [0, 1, 2].map(|channel| (sum[channel] / sum[3]) as f32);
                }
            }
        }
        colors
            .into_iter()
            .map(|color| color.map(|channel| channel.round().clamp(0.0, 255.0) as u8))
            .collect()
    }
}

/// Finds the colors of a palette that are nearest to a color. What it finds it keeps, as
/// most frames have the same colors over and over.
struct Nearest<'a> {
    palette: &'a [[u8; 3]],
    /// For each group of colors, of 128 steps of each of red, green and blue, the four
    /// colors of the palette nearest to its middle, nearest first, once `known`.
    found: Vec<[u8; 4]>,
    known: Vec<bool>,
}

impl<'a> Nearest<'a> {
    fn new(palette: &'a [[u8; 3]]) -> Self {
        Self {
            palette,
            found: vec![[0; 4]; 1 << 21],
            known: vec![false; 1 << 21],
        }
    }

    fn near(&mut self, [red, green, blue]: [u8; 3]) -> [u8; 4] {
        let group =
            usize::from(red >> 1) << 14 | usize::from(green >> 1) << 7 | usize::from(blue >> 1);
        if !self.known[group] {
            let middle = [red | 1, green | 1, blue | 1];
            let mut found = [(i64::MAX, 0u8); 4];
            for (index, &color) in self.palette.iter().enumerate() {
                let mut next = (distance(color, middle), index as u8);
                for place in &mut found {
                    if next.0 < place.0 {
                        std::mem::swap(place, &mut next);
                    }
                }
            }
            // A palette of fewer than four colors has its nearest again in the places left.
            self.found[group] = found.map(|(far, index)| match far {
                i64::MAX => found[0].1,
                _ => index,
            });
            self.known[group] = true;
        }
        self.found[group]
    }

    /// The color of the palette to draw a pixel of a color with, where `level` is the
    /// pixel's place in the pattern, from 0 to 63. Where the color lies between two of the
    /// palette, the pixels at the lower levels get the further of the two, and as many of
    /// them as it takes for the two to look like the color from a little way off.
    fn patterned(&mut self, color: [u8; 3], level: i64) -> u8 {
        let near = self.near(color);
        let nearest = near
            .into_iter()
            .min_by_key(|&index| distance(self.palette[usize::from(index)], color))
            .unwrap();
        let first = self.palette[usize::from(nearest)];
        let off = [0, 1, 2].map(|channel| i64::from(color[channel]) - i64::from(first[channel]));
        // Drawn in the nearest color alone, the pixel is off by this much.
        let alone = off.iter().map(|off| off * off).sum::<i64>();
        let mut best = (alone * OFF, nearest, 0);
        for second in near {
            let other = self.palette[usize::from(second)];
            let along =
                [0, 1, 2].map(|channel| i64::from(other[channel]) - i64::from(first[channel]));
            let length = along.iter().map(|along| along * along).sum::<i64>();
            let reach = (0..3)
                .map(|channel| off[channel] * along[channel])
                .sum::<i64>();
            if length == 0 || reach <= 0 {
                continue;
            }
            // The color is `reach / length` of the way to the other, and that many of the
            // pixels get it. What they then look like is off by how far the color lies
            // beside the line between the two, and grainy by how far apart the two are.
            let reach = reach.min(length);
            let beside = alone - reach * reach / length;
            let grain = reach * (length - reach) / length;
            let cost = beside * OFF + grain;
            if cost < best.0 {
                best = (cost, second, (reach * 64 + length / 2) / length);
            }
        }
        // `best.2` of the 64 pixels of a square get the other color.
        match level < best.2 {
            true => best.1,
            false => nearest,
        }
    }
}

fn distance(a: [u8; 3], b: [u8; 3]) -> i64 {
    (0..3)
        .map(|channel| (i64::from(a[channel]) - i64::from(b[channel])).pow(2))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder as _;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("shader-lab-{}-{name}", std::process::id()));
        std::fs::remove_file(&path).ok();
        path
    }

    fn frames(path: &Path) -> Vec<image::Frame> {
        let file = BufReader::new(File::open(path).unwrap());
        image::codecs::gif::GifDecoder::new(file)
            .unwrap()
            .into_frames()
            .collect_frames()
            .unwrap()
    }

    #[test]
    fn frames_are_thinned_and_keep_their_speed() {
        let path = scratch("thinned.gif");
        let mut gif = Gif::create(&path, 4, 2, 30.0).unwrap();
        for index in 0..30u8 {
            gif.append(&[index * 8, 0, 0, 255].repeat(8)).unwrap();
        }
        assert!(gif.finish(|_| true).unwrap());
        let held = gif.held.path.clone();
        drop(gif);
        assert!(
            !held.exists(),
            "the frames are not kept once the file is written"
        );

        let frames = frames(&path);
        // Thirty frames a second become fifteen, and a second of them is still a second.
        assert_eq!(frames.len(), 15);
        let milliseconds = frames
            .iter()
            .map(|frame| frame.delay().numer_denom_ms().0)
            .sum::<u32>();
        assert_eq!(milliseconds, 1000);
        assert_eq!(frames[0].buffer().dimensions(), (4, 2));
        // So few colors are all kept as they are.
        assert_eq!(frames[1].buffer().get_pixel(0, 0).0, [16, 0, 0, 255]);
        std::fs::remove_file(&path).ok();
    }

    /// Eight frames of squares, each of a color of its own, hold far more colors than a GIF
    /// can. All of the frames are drawn with the same 256, and patterns of those stand in
    /// for the rest.
    #[test]
    fn colors_are_shared_by_the_frames_and_patterned() {
        let (width, height) = (256u32, 64u32);
        // The color of the square of eight by eight pixels that a pixel is in.
        let wanted = |frame: u32, x: u32, y: u32| -> [u8; 3] {
            let level = (y / 8 * 32 + x / 8) as u8;
            match frame {
                0 => [level, level / 2, 0],
                1 => [0, level, level / 2],
                2 => [level / 2, 0, level],
                3 => [level, 0, level / 2],
                4 => [level / 2, level, 0],
                5 => [0, level / 2, level],
                6 => [level, level, 255 - level],
                _ => [level, level, level],
            }
        };
        let path = scratch("squares.gif");
        let mut gif = Gif::create(&path, width, height, 10.0).unwrap();
        for frame in 0..8 {
            let rgba = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let [red, green, blue] = wanted(frame, x, y);
                    [red, green, blue, 255]
                })
                .collect::<Vec<_>>();
            gif.append(&rgba).unwrap();
        }
        assert!(gif.finish(|_| true).unwrap());
        drop(gif);

        let frames = frames(&path);
        assert_eq!(frames.len(), 8);
        let colors = frames
            .iter()
            .flat_map(|frame| frame.buffer().pixels().map(|pixel| pixel.0))
            .collect::<std::collections::HashSet<_>>();
        assert!(colors.len() <= COLORS, "{} colors", colors.len());

        // From a little way off a square looks like the color it was to have: taken
        // together, its pixels are nearer to it than any one color there is to draw with.
        let (mut off, mut compared) = (0.0f32, 0.0f32);
        for (index, frame) in frames.iter().enumerate() {
            for (left, top) in
                (0..height / 8).flat_map(|y| (0..width / 8).map(move |x| (x * 8, y * 8)))
            {
                let pixels = (0..8)
                    .flat_map(|y| (0..8).map(move |x| (left + x, top + y)))
                    .map(|(x, y)| frame.buffer().get_pixel(x, y).0)
                    .collect::<Vec<_>>();
                for channel in 0..3 {
                    let drawn = pixels
                        .iter()
                        .map(|pixel| f32::from(pixel[channel]))
                        .sum::<f32>()
                        / 64.0;
                    let wanted = f32::from(wanted(index as u32, left, top)[channel]);
                    off += (wanted - drawn).abs();
                    compared += 1.0;
                }
            }
        }
        // Drawn in the nearest of the 256 alone, they are off by 1.3 of 255 on average.
        let off = off / compared;
        assert!(off < 0.5, "the squares are off by {off} on average");
        std::fs::remove_file(&path).ok();
    }

    /// A small square crosses a picture that is otherwise still. Every frame plays back
    /// whole, though after the first the file holds little more than the square.
    #[test]
    fn only_what_changes_is_stored() {
        let (width, height) = (200u32, 100u32);
        let color = |frame: u32, x: u32, y: u32| -> [u8; 3] {
            let left = frame * 10;
            // Two frames in the middle are the same as the one before them.
            let left = if (5..=6).contains(&frame) { 40 } else { left };
            match (left..left + 8).contains(&x) && (40..48).contains(&y) {
                true => [250, 240, 10],
                false => [(x * 255 / width) as u8, (y * 255 / height) as u8, 90],
            }
        };
        let path = scratch("moving.gif");
        let mut gif = Gif::create(&path, width, height, 10.0).unwrap();
        for frame in 0..12 {
            let rgba = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let [red, green, blue] = color(frame, x, y);
                    [red, green, blue, 255]
                })
                .collect::<Vec<_>>();
            gif.append(&rgba).unwrap();
        }
        assert!(gif.finish(|_| true).unwrap());
        drop(gif);

        let frames = frames(&path);
        assert_eq!(frames.len(), 12);
        let milliseconds = frames
            .iter()
            .map(|frame| frame.delay().numer_denom_ms().0)
            .sum::<u32>();
        assert_eq!(milliseconds, 1200);
        // The square is where it should be in every frame, and gone from where it was.
        for (index, frame) in frames.iter().enumerate() {
            let index = index as u32;
            let left = if (5..=6).contains(&index) {
                40
            } else {
                index * 10
            };
            let near = |x: u32, y: u32| {
                let (drawn, wanted) = (frame.buffer().get_pixel(x, y), color(index, x, y));
                (0..3).all(|channel| drawn[channel].abs_diff(wanted[channel]) < 24)
            };
            assert!(near(left + 4, 44), "the square in frame {index}");
            assert!(
                near((left + 104) % width, 44),
                "the still part of frame {index}"
            );
            if index > 0 && left >= 10 {
                assert!(near(left - 6, 44), "where the square was in frame {index}");
            }
        }
        // The first frame takes most of the file: the eleven after it, a fraction each.
        let whole = {
            let path = scratch("first.gif");
            let mut gif = Gif::create(&path, width, height, 10.0).unwrap();
            let rgba = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let [red, green, blue] = color(0, x, y);
                    [red, green, blue, 255]
                })
                .collect::<Vec<_>>();
            gif.append(&rgba).unwrap();
            gif.finish(|_| true).unwrap();
            let size = std::fs::metadata(&path).unwrap().len();
            std::fs::remove_file(&path).ok();
            size
        };
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(
            size < whole * 2,
            "{size} bytes for twelve frames, {whole} for one"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn writing_can_be_stopped() {
        let path = scratch("stopped.gif");
        let mut gif = Gif::create(&path, 4, 2, 10.0).unwrap();
        for _ in 0..4 {
            gif.append(&[0, 0, 0, 255].repeat(8)).unwrap();
        }
        let mut asked = 0;
        let written = gif.finish(|_| {
            asked += 1;
            asked < 3
        });
        assert!(!written.unwrap());
        std::fs::remove_file(&path).ok();
    }
}
