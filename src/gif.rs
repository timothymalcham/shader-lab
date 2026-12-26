//! Animated GIF files, which loop forever and hold no sound.

use anyhow::{Context as _, Result};
use image::{
    Delay, Frame, RgbaImage,
    codecs::gif::{GifEncoder, Repeat},
};
use std::{fs::File, io::BufWriter, path::Path};

/// The most frames a second a file gets. More makes a large file larger for little to see.
const MAX_FRAME_RATE: f32 = 20.0;

pub struct Gif {
    encoder: GifEncoder<BufWriter<File>>,
    width: u32,
    height: u32,
    /// One frame in this many is kept.
    every: u32,
    /// How many of the kept frames play in a second.
    frame_rate: f64,
    offered: u32,
    kept: u32,
}

impl Gif {
    /// Starts a file at `path` for frames that come `frame_rate` to the second. It keeps
    /// every frame, every second frame, or as few as it takes to stay at a rate GIFs play
    /// well.
    pub fn create(path: &Path, width: u32, height: u32, frame_rate: f32) -> Result<Self> {
        let frame_rate = frame_rate.max(1.0);
        let every = (frame_rate / MAX_FRAME_RATE).ceil().max(1.0) as u32;
        let file = File::create_new(path).context("the file cannot be written")?;
        // The colors of a frame are picked from a tenth of its pixels, which is far quicker
        // than from all of them and looks the same.
        let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), 10);
        encoder.set_repeat(Repeat::Infinite)?;
        Ok(Self {
            encoder,
            width,
            height,
            every,
            frame_rate: f64::from(frame_rate) / f64::from(every),
            offered: 0,
            kept: 0,
        })
    }

    /// Offers the next frame, as tightly packed RGBA rows.
    pub fn append(&mut self, rgba: Vec<u8>) -> Result<()> {
        let keep = self.offered.is_multiple_of(self.every);
        self.offered += 1;
        if !keep {
            return Ok(());
        }
        // A GIF counts time in hundredths of a second. Each frame takes up what the
        // frames before it left over, so that the whole plays at the right speed.
        let starts = |frame: u32| (f64::from(frame) * 100.0 / self.frame_rate).round() as u32;
        let hundredths = (starts(self.kept + 1) - starts(self.kept)).max(2);
        self.kept += 1;
        let image = RgbaImage::from_raw(self.width, self.height, rgba)
            .context("a frame is not the size of the file")?;
        let delay = Delay::from_numer_denom_ms(hundredths * 10, 1);
        self.encoder
            .encode_frame(Frame::from_parts(image, 0, 0, delay))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder as _;

    #[test]
    fn frames_are_thinned_and_keep_their_speed() {
        let path = std::env::temp_dir().join(format!("shader-lab-{}.gif", std::process::id()));
        std::fs::remove_file(&path).ok();
        let mut gif = Gif::create(&path, 4, 2, 30.0).unwrap();
        for index in 0..30u8 {
            gif.append([index * 8, 0, 0, 255].repeat(8)).unwrap();
        }
        drop(gif);

        let file = std::io::BufReader::new(File::open(&path).unwrap());
        let frames = image::codecs::gif::GifDecoder::new(file)
            .unwrap()
            .into_frames()
            .collect_frames()
            .unwrap();
        // Thirty frames a second become fifteen, and a second of them is still a second.
        assert_eq!(frames.len(), 15);
        let milliseconds = frames
            .iter()
            .map(|frame| frame.delay().numer_denom_ms().0)
            .sum::<u32>();
        assert_eq!(milliseconds, 1000);
        assert_eq!(frames[0].buffer().dimensions(), (4, 2));
        std::fs::remove_file(&path).ok();
    }
}
