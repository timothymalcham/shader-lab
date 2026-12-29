//! Hardware video decoding and encoding through AVFoundation. Frames are BGRA pixel buffers.
//! An export copies sound from its source as it is. Sound is decoded only to tell how loud
//! it is, for shaders that follow it.

use anyhow::{Context as _, Result, anyhow, bail};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderOutput, AVAssetReaderStatus, AVAssetReaderTrackOutput,
    AVAssetReaderVideoCompositionOutput, AVAssetTrack, AVAssetWriter, AVAssetWriterInput,
    AVAssetWriterInputPixelBufferAdaptor, AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo,
    AVURLAsset, AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
    AVVideoComposition, AVVideoCompressionPropertiesKey, AVVideoHeightKey,
    AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey, AVVideoWidthKey,
    AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMTimeRange, kCMTimePositiveInfinity,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetIOSurface, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};
use objc2_io_surface::IOSurfaceRef;
use std::{
    path::Path,
    ptr::NonNull,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Frame {
    /// Seconds from the start of the video.
    pub time: f64,
    buffer: CFRetained<CVPixelBuffer>,
}

impl Frame {
    pub fn size(&self) -> (u32, u32) {
        (
            CVPixelBufferGetWidth(&self.buffer) as u32,
            CVPixelBufferGetHeight(&self.buffer) as u32,
        )
    }

    /// The memory the decoder left the frame in, which the GPU can read where it is. `None`
    /// for a frame that is in ordinary memory.
    pub fn surface(&self) -> Option<CFRetained<IOSurfaceRef>> {
        CVPixelBufferGetIOSurface(Some(&self.buffer))
    }

    /// Calls `f` with the frame's BGRA bytes and the length of a row in bytes.
    pub fn with_bytes<R>(&self, f: impl FnOnce(&[u8], u32) -> R) -> Option<R> {
        let flags = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: The buffer is unlocked below, and the bytes are only borrowed in between.
        unsafe {
            if CVPixelBufferLockBaseAddress(&self.buffer, flags) != 0 {
                return None;
            }
            let base = CVPixelBufferGetBaseAddress(&self.buffer) as *const u8;
            let stride = CVPixelBufferGetBytesPerRow(&self.buffer);
            let (width, height) = self.size();
            let result = (!base.is_null() && height > 0).then(|| {
                // The last row may end at the pixel data rather than at the stride.
                let len = stride * (height as usize - 1) + width as usize * 4;
                f(std::slice::from_raw_parts(base, len), stride as u32)
            });
            CVPixelBufferUnlockBaseAddress(&self.buffer, flags);
            result
        }
    }
}

pub struct Video {
    asset: Retained<AVURLAsset>,
    track: Retained<AVAssetTrack>,
    /// Applies the track's rotation, for video recorded in portrait. `None` when frames are
    /// already upright, which reads them without a compositing pass.
    composition: Option<Retained<AVVideoComposition>>,
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderOutput>,
    pub frame_rate: f32,
    /// Seconds.
    pub duration: f64,
    range: Range,
    /// Where reading last started, if not at the video's first frame.
    from: Option<f64>,
    /// Whether reading stops at the end of the range. It does not after going to a place
    /// past that end, which reads on to the end of the video.
    bounded: bool,
}

/// A part of a video: the times in seconds of its first frame and of its last. `None` is the
/// video's own first or last.
pub type Range = (Option<f64>, Option<f64>);

/// How far a frame's time may be from one it is held against and still be that time.
const SLACK: f64 = 0.0005;

impl Video {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_range(path, (None, None))
    }

    /// Opens a video to read a part of it.
    pub fn open_range(path: &Path, range: Range) -> Result<Self> {
        let path = path.to_str().context("the path is not valid UTF-8")?;
        // SAFETY: Plain AVFoundation calls with valid arguments, used from this thread only.
        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            let media_type = AVMediaTypeVideo.context("AVFoundation is unavailable")?;
            #[allow(deprecated)]
            let track = asset
                .tracksWithMediaType(media_type)
                .firstObject()
                .context("the file has no video track")?;

            let transform = track.preferredTransform();
            let upright = transform.a == 1.0
                && transform.b == 0.0
                && transform.c == 0.0
                && transform.d == 1.0;
            #[allow(deprecated)]
            let composition = (!upright)
                .then(|| AVVideoComposition::videoCompositionWithPropertiesOfAsset(&asset));

            let (reader, output) = start_reading(&asset, &track, composition.as_deref(), range.0)?;
            Ok(Self {
                range,
                from: range.0,
                bounded: true,
                frame_rate: track.nominalFrameRate(),
                #[allow(deprecated)]
                duration: asset.duration().seconds(),
                asset,
                track,
                composition,
                reader,
                output,
            })
        }
    }

    /// Which part of the video is read. A later start is gone to at the next [`Self::rewind`].
    pub fn set_range(&mut self, range: Range) {
        self.range = range;
        self.bounded = true;
    }

    /// Starts decoding from the frame on screen `time` seconds into the video.
    pub fn seek(&mut self, time: f64) -> Result<()> {
        // SAFETY: As in `open`.
        unsafe {
            self.reader.cancelReading();
            let (reader, output) = start_reading(
                &self.asset,
                &self.track,
                self.composition.as_deref(),
                Some(time),
            )?;
            self.reader = reader;
            self.output = output;
        }
        self.from = Some(time);
        self.bounded = self.range.1.is_none_or(|end| time <= end + SLACK);
        Ok(())
    }

    /// Starts decoding from the first frame again.
    pub fn rewind(&mut self) -> Result<()> {
        // SAFETY: As in `open`.
        unsafe {
            self.reader.cancelReading();
            let (reader, output) = start_reading(
                &self.asset,
                &self.track,
                self.composition.as_deref(),
                self.range.0,
            )?;
            self.reader = reader;
            self.output = output;
        }
        self.from = self.range.0;
        self.bounded = true;
        Ok(())
    }

    /// Decodes the next frame, or returns `None` at the end of the video.
    pub fn next_frame(&mut self) -> Option<Frame> {
        // SAFETY: As in `open`.
        unsafe {
            if self.reader.status() != AVAssetReaderStatus::Reading {
                return None;
            }
            loop {
                let sample = self.output.copyNextSampleBuffer()?;
                // Some samples carry no image, such as markers at edit boundaries.
                if let Some(buffer) = sample.image_buffer() {
                    let mut time = sample.presentation_time_stamp().seconds();
                    if let Some(start) = self.from {
                        if time < start - SLACK {
                            continue;
                        }
                        // The first frame comes with the time reading was started from.
                        if time < start + SLACK {
                            time = start;
                        }
                    }
                    if self.bounded && self.range.1.is_some_and(|end| time > end + SLACK) {
                        return None;
                    }
                    return Some(Frame { time, buffer });
                }
            }
        }
    }
}

/// A video that is shown as it is at whatever time it is asked for, over and over if that
/// is past its end. What it shows depends on the time alone and not on how it got there, so
/// that it stays in step with another video that is gone through by hand.
pub struct Clip {
    video: Video,
    /// Seconds from its start to where it starts over.
    length: f64,
    /// The time it was last asked for, within its length.
    at: Option<f64>,
    /// The decoded frame that follows the one shown.
    next: Option<Frame>,
}

/// How many seconds of frames are decoded only to get past them. Further on than that, it
/// is quicker to start reading there.
const SKIPPED: f64 = 1.0;

impl Clip {
    /// Opens a video, and returns it with its first frame.
    pub fn open(path: &Path) -> Result<(Self, Frame)> {
        Self::open_at(path, 0.0)
    }

    /// Opens a video, and returns it with the frame it shows at a time.
    pub fn open_at(path: &Path, time: f64) -> Result<(Self, Frame)> {
        let video = Video::open_range(path, (Some(time), None))?;
        // A file can go on after its last frame, with sound.
        // SAFETY: As in `Video::open`.
        #[allow(deprecated)]
        let range = unsafe { video.track.timeRange() };
        // SAFETY: Plain arithmetic on two times.
        let end = unsafe { range.start.seconds() + range.duration.seconds() };
        let frame = 1.0 / f64::from(video.frame_rate.max(1.0));
        let mut clip = Self {
            length: if end.is_finite() {
                end.max(frame)
            } else {
                frame
            },
            video,
            at: None,
            next: None,
        };
        let first = clip.go_to(time).context("the video has no frames")?;
        Ok((clip, first))
    }

    /// Goes to a time as [`Self::go_to`] does, but stands still at the end of the video
    /// instead of starting over.
    pub fn go_to_or_end(&mut self, time: f64) -> Option<Frame> {
        self.go_to(time.min(self.length - SLACK))
    }

    /// Goes to a time, and returns the frame to show there unless it is shown already.
    pub fn go_to(&mut self, time: f64) -> Option<Frame> {
        // A frame's time is held against another video's, which can be a hair off.
        let mut at = time.max(0.0) % self.length;
        if self.length - at < SLACK / 2.0 {
            at = 0.0;
        }
        let was = self.at.replace(at);
        if was == Some(at) {
            return None;
        }
        let mut newest = None;
        let far = |next: &Frame| at - next.time > SKIPPED;
        if was.is_none_or(|was| at < was) || self.next.as_ref().is_some_and(far) {
            self.next = None;
            self.video.seek(at).ok()?;
            newest = self.video.next_frame();
            self.next = self.video.next_frame();
        }
        while self
            .next
            .as_ref()
            .is_some_and(|next| next.time <= at + SLACK / 2.0)
        {
            newest = self.next.take();
            self.next = self.video.next_frame();
        }
        newest
    }

    /// Seconds from the time it was last asked for to when it shows another frame.
    pub fn until_next(&self) -> f64 {
        let next = self.next.as_ref().map_or(self.length, |next| next.time);
        (next - self.at.unwrap_or(0.0)).max(0.0)
    }
}

/// What there is to know of a video without decoding any of it.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub size: (u32, u32),
    pub frame_rate: f32,
    pub seconds: f64,
}

pub fn measure(path: &Path) -> Result<Facts> {
    let path = path.to_str().context("the path is not valid UTF-8")?;
    // SAFETY: As in `Video::open`.
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let track = asset
            .tracksWithMediaType(AVMediaTypeVideo.context("AVFoundation is unavailable")?)
            .firstObject()
            .context("the file has no video track")?;
        let size = track.naturalSize();
        // A video recorded in portrait is stored on its side.
        let turned = track.preferredTransform();
        let side = |x: f64, y: f64| (x * size.width + y * size.height).abs().round() as u32;
        #[allow(deprecated)]
        let range = track.timeRange();
        Ok(Facts {
            size: (side(turned.a, turned.c), side(turned.b, turned.d)),
            frame_rate: track.nominalFrameRate(),
            seconds: range.start.seconds() + range.duration.seconds(),
        })
    }
}

unsafe fn start_reading(
    asset: &AVURLAsset,
    track: &AVAssetTrack,
    composition: Option<&AVVideoComposition>,
    start: Option<f64>,
) -> Result<(Retained<AVAssetReader>, Retained<AVAssetReaderOutput>)> {
    unsafe {
        let reader = AVAssetReader::assetReaderWithAsset_error(asset)
            .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
        if let Some(start) = start {
            // A start that falls within a frame's time on screen gets that frame. One a
            // little before a frame would get the frame before it as well, cut short.
            reader.setTimeRange(from(start + SLACK / 2.0, None));
        }

        // SAFETY: CFString and NSString are toll-free bridged.
        let format_key = &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString);
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let format: &AnyObject = &format;
        // Frames the GPU can read where they are, without a copy through this process.
        let metal_key =
            &*(kCVPixelBufferMetalCompatibilityKey as *const CFString as *const NSString);
        let metal = NSNumber::new_bool(true);
        let metal: &AnyObject = &metal;
        let settings = NSDictionary::from_slices(&[format_key, metal_key], &[format, metal]);

        let output: Retained<AVAssetReaderOutput> = match composition {
            Some(composition) => {
                let output = AVAssetReaderVideoCompositionOutput::
                    assetReaderVideoCompositionOutputWithVideoTracks_videoSettings(
                        &NSArray::from_slice(&[track]),
                        Some(&settings),
                    );
                output.setVideoComposition(Some(composition));
                Retained::into_super(output)
            }
            None => Retained::into_super(
                AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                    track,
                    Some(&settings),
                ),
            ),
        };
        // The frames are only read, so they can stay in the decoder's own memory.
        output.setAlwaysCopiesSampleData(false);

        if !reader.canAddOutput(&output) {
            bail!("the video cannot be decoded to BGRA");
        }
        reader.addOutput(&output);
        if !reader.startReading() {
            let reason = reader
                .error()
                .map(|error| error.localizedDescription().to_string())
                .unwrap_or_else(|| "unknown error".into());
            bail!("the video cannot be read: {reason}");
        }
        Ok((reader, output))
    }
}

/// The time from `start` seconds on, to `end` or without one.
fn from(start: f64, end: Option<f64>) -> CMTimeRange {
    // SAFETY: These make a time from numbers, and read a constant.
    unsafe {
        CMTimeRange {
            start: CMTime::with_seconds(start.max(0.0), 60_000),
            duration: match end {
                Some(end) => CMTime::with_seconds((end - start).max(0.0), 60_000),
                None => kCMTimePositiveInfinity,
            },
        }
    }
}

/// The kind of sound a video has, as the four letters its file gives it, such as `aac `.
/// `None` when it has no sound.
pub fn sound_kind(source: &Path) -> Option<String> {
    // SAFETY: As in `Video::open`.
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(source.to_str()?));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let track = asset.tracksWithMediaType(AVMediaTypeAudio?).firstObject()?;
        let description = track.formatDescriptions().firstObject()?;
        // SAFETY: A track's format descriptions are CMFormatDescriptions.
        let description = &*(Retained::as_ptr(&description) as *const CMFormatDescription);
        let kind = description.media_sub_type().to_be_bytes();
        Some(String::from_utf8_lossy(&kind).trim().to_string())
    }
}

/// How loud the sound of a video is from moment to moment.
pub struct Loudness {
    /// The mean of the squares of the samples in each [`Loudness::RATE`]th of a second.
    squares: Vec<f32>,
    /// The loudest it gets, as [`Loudness::at`] measures it before scaling.
    loudest: f32,
}

impl Loudness {
    /// How many measures are kept of each second.
    const RATE: f64 = 120.0;
    /// How many of them one reading takes in: a thirtieth of a second, which is long enough
    /// to hold a cycle of the lowest notes.
    const SPAN: usize = 4;
    /// Quieter than this at its loudest, sound counts as silence: 80 dB below full.
    const SILENCE: f32 = 0.0001;

    /// Decodes the first audio track of the file at `path`. `None` when it has no sound or
    /// its sound cannot be decoded.
    pub fn read(path: &Path) -> Option<Self> {
        let mut sums: Vec<(f64, u32)> = Vec::new();
        // SAFETY: As in `Video::open`. The samples are read as the settings ask for them:
        // whole 16-bit numbers, the channels one after another.
        objc2::rc::autoreleasepool(|_| unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            #[allow(deprecated)]
            let track = asset.tracksWithMediaType(AVMediaTypeAudio?).firstObject()?;
            let reader = AVAssetReader::assetReaderWithAsset_error(&asset).ok()?;
            // The keys of AVFAudio's settings, which are their own names.
            let number = |value: u32| -> Retained<AnyObject> {
                Retained::into_super(Retained::into_super(Retained::into_super(
                    NSNumber::new_u32(value),
                )))
            };
            let settings = [
                ("AVFormatIDKey", number(u32::from_be_bytes(*b"lpcm"))),
                ("AVLinearPCMBitDepthKey", number(16)),
                ("AVLinearPCMIsFloatKey", number(0)),
                ("AVLinearPCMIsBigEndianKey", number(0)),
                ("AVLinearPCMIsNonInterleaved", number(0)),
            ];
            let keys = settings.each_ref().map(|(key, _)| NSString::from_str(key));
            let settings = NSDictionary::from_slices(
                &keys.each_ref().map(|key| &**key),
                &settings.each_ref().map(|(_, value)| &**value),
            );
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &track,
                Some(&settings),
            );
            output.setAlwaysCopiesSampleData(false);
            if !reader.canAddOutput(&output) {
                return None;
            }
            reader.addOutput(&output);
            if !reader.startReading() {
                return None;
            }

            let mut bytes = Vec::new();
            while let Some(sample) = objc2::rc::autoreleasepool(|_| output.copyNextSampleBuffer()) {
                let count = sample.num_samples() as usize;
                let (start, length) = (
                    sample.presentation_time_stamp().seconds(),
                    sample.duration().seconds(),
                );
                let Some(block) = sample.data_buffer() else {
                    continue;
                };
                let size = block.data_length();
                if count == 0 || size < count * 2 || !start.is_finite() || !length.is_finite() {
                    continue;
                }
                bytes.resize(size, 0u8);
                let Some(to) = std::ptr::NonNull::new(bytes.as_mut_ptr().cast()) else {
                    continue;
                };
                if block.copy_data_bytes(0, size, to) != 0 {
                    continue;
                }
                let channels = size / 2 / count;
                for (index, together) in bytes.chunks_exact(channels * 2).enumerate() {
                    let time = start + length * index as f64 / count as f64;
                    // Sound from before the video starts is not heard.
                    if time < 0.0 {
                        continue;
                    }
                    let square = together
                        .chunks_exact(2)
                        .map(|value| {
                            let value = f64::from(i16::from_le_bytes([value[0], value[1]]));
                            (value / 32768.0).powi(2)
                        })
                        .sum::<f64>()
                        / channels as f64;
                    let at = (time * Self::RATE) as usize;
                    if at >= sums.len() {
                        sums.resize(at + 1, (0.0, 0));
                    }
                    sums[at].0 += square;
                    sums[at].1 += 1;
                }
            }
            Some(())
        })?;

        let squares = sums
            .into_iter()
            .map(|(sum, count)| (sum / f64::from(count.max(1))) as f32)
            .collect::<Vec<_>>();
        let mut loudness = Self {
            squares,
            loudest: 1.0,
        };
        loudness.loudest = (0..loudness.squares.len())
            .map(|at| loudness.measure(at))
            .fold(0.0, f32::max);
        (loudness.loudest >= Self::SILENCE).then_some(loudness)
    }

    /// How loud the sound is over the measures from `at` on.
    fn measure(&self, at: usize) -> f32 {
        let squares = self.squares.iter().skip(at).take(Self::SPAN);
        (squares.sum::<f32>() / Self::SPAN as f32).sqrt()
    }

    /// How loud the sound is `time` seconds in: from 0 for silence to 1 for the loudest the
    /// video gets.
    pub fn at(&self, time: f64) -> f32 {
        let at = (time.max(0.0) * Self::RATE).round() as usize;
        (self.measure(at) / self.loudest).clamp(0.0, 1.0)
    }
}

/// The sound of a video on its way into another file, still encoded as it was.
struct Audio {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
    input: Retained<AVAssetWriterInput>,
    /// The sample that is next to be written.
    pending: Option<Retained<CMSampleBuffer>>,
    /// Whether all of it has been written.
    finished: bool,
}

/// The kinds of sound an MP4 file can hold as they are.
const COPIED_AUDIO: [&[u8; 4]; 4] = [b"aac ", b"alac", b"ac-3", b".mp3"];

impl Audio {
    /// Starts reading the first audio track of the file at `source`, from `start` seconds
    /// to `end`. `None` when it has no sound, or sound of a kind that an MP4 file cannot
    /// hold without encoding it again.
    unsafe fn open(source: &Path, start: f64, end: Option<f64>) -> Option<Self> {
        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(source.to_str()?));
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            #[allow(deprecated)]
            let track = asset.tracksWithMediaType(AVMediaTypeAudio?).firstObject()?;
            let description = track.formatDescriptions().firstObject()?;
            // SAFETY: A track's format descriptions are CMFormatDescriptions.
            let description = &*(Retained::as_ptr(&description) as *const CMFormatDescription);
            let kind = description.media_sub_type().to_be_bytes();
            if !COPIED_AUDIO.contains(&&kind) {
                return None;
            }

            let reader = AVAssetReader::assetReaderWithAsset_error(&asset).ok()?;
            // No settings: the samples come out as the file holds them.
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &track, None,
            );
            output.setAlwaysCopiesSampleData(false);
            if start > 0.0 || end.is_some() {
                reader.setTimeRange(from(start, end));
            }
            if !reader.canAddOutput(&output) {
                return None;
            }
            reader.addOutput(&output);
            if !reader.startReading() {
                return None;
            }
            let input =
                AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                    AVMediaTypeAudio?,
                    None,
                    Some(description),
                );
            input.setExpectsMediaDataInRealTime(false);
            Some(Self {
                reader,
                output,
                input,
                pending: None,
                finished: false,
            })
        }
    }
}

/// Encodes BGRA frames into an H.264 MP4 file.
pub struct Writer {
    audio: Option<Audio>,
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    width: u32,
    height: u32,
    /// Where in the source of the sound the file starts, in seconds.
    start: f64,
    /// Where in the source of the sound the file ends, if before the sound does.
    end: Option<f64>,
}

impl Writer {
    /// Starts a file at `path`, which must not exist. The sides must be even. The file gets
    /// the sound of the video at `audio_from` that plays over `range`, if it has any that
    /// can be copied.
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        frame_rate: f32,
        audio_from: Option<&Path>,
        range: Range,
    ) -> Result<Self> {
        let start = range.0.unwrap_or(0.0);
        // The last frame stays on screen for as long as any other.
        let end = range
            .1
            .map(|end| end + 1.0 / f64::from(frame_rate.max(1.0)));
        let path = path.to_str().context("the path is not valid UTF-8")?;
        // SAFETY: Plain AVFoundation calls with valid arguments, used from this thread only.
        unsafe {
            let unavailable = "AVFoundation is unavailable";
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(
                &url,
                AVFileTypeMPEG4.context(unavailable)?,
            )
            .map_err(|error| anyhow!("{}", error.localizedDescription()))?;

            // Shaders make noise and hard edges, which need more bits than camera footage.
            let bit_rate =
                f64::from(width) * f64::from(height) * f64::from(frame_rate.max(1.0)) * 0.3;
            let compression = dictionary(&[(
                AVVideoAverageBitRateKey.context(unavailable)?,
                &NSNumber::new_f64(bit_rate.max(1_000_000.0)),
            )]);
            let color = dictionary(&[
                (
                    AVVideoColorPrimariesKey.context(unavailable)?,
                    AVVideoColorPrimaries_ITU_R_709_2.context(unavailable)?,
                ),
                (
                    AVVideoTransferFunctionKey.context(unavailable)?,
                    AVVideoTransferFunction_ITU_R_709_2.context(unavailable)?,
                ),
                (
                    AVVideoYCbCrMatrixKey.context(unavailable)?,
                    AVVideoYCbCrMatrix_ITU_R_709_2.context(unavailable)?,
                ),
            ]);
            let settings = dictionary(&[
                (
                    AVVideoCodecKey.context(unavailable)?,
                    AVVideoCodecTypeH264.context(unavailable)?,
                ),
                (
                    AVVideoWidthKey.context(unavailable)?,
                    &NSNumber::new_u32(width),
                ),
                (
                    AVVideoHeightKey.context(unavailable)?,
                    &NSNumber::new_u32(height),
                ),
                (
                    AVVideoCompressionPropertiesKey.context(unavailable)?,
                    &compression,
                ),
                (AVVideoColorPropertiesKey.context(unavailable)?, &color),
            ]);
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                AVMediaTypeVideo.context(unavailable)?,
                Some(&settings),
            );
            input.setExpectsMediaDataInRealTime(false);

            // SAFETY: CFString and NSString are toll-free bridged.
            let format_key =
                &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString);
            let attributes =
                dictionary(&[(format_key, &NSNumber::new_u32(kCVPixelFormatType_32BGRA))]);
            let adaptor = AVAssetWriterInputPixelBufferAdaptor::
                assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                    &input,
                    Some(&attributes),
                );

            if !writer.canAddInput(&input) {
                bail!("the video cannot be encoded at {width} × {height}");
            }
            writer.addInput(&input);
            let audio = audio_from
                .and_then(|source| Audio::open(source, start, end))
                .filter(|audio| writer.canAddInput(&audio.input));
            if let Some(audio) = &audio {
                writer.addInput(&audio.input);
            }
            if !writer.startWriting() {
                bail!("the file cannot be written: {}", failure(&writer));
            }
            writer.startSessionAtSourceTime(CMTime::with_seconds(start, 60_000));
            Ok(Self {
                start,
                end,
                audio,
                writer,
                input,
                adaptor,
                width,
                height,
            })
        }
    }

    /// Whether the file gets the sound of the video it was made from.
    pub fn has_sound(&self) -> bool {
        self.audio.is_some()
    }

    /// Adds a frame of tightly packed BGRA rows, shown `time` seconds into the video.
    pub fn append(&mut self, bgra: &[u8], time: f64) -> Result<()> {
        let (width, height) = (self.width as usize, self.height as usize);
        assert_eq!(bgra.len(), width * height * 4);
        let time = time + self.start;
        // The sound goes in alongside the frames it plays with.
        while self.copy_audio(Some(time))? {}
        // SAFETY: The pixel buffer is written between lock and unlock, within its bounds.
        unsafe {
            // The encoder takes frames at its own pace. The file also keeps the picture and
            // the sound in step, and takes no more frames while it is waiting for sound.
            while !self.input.isReadyForMoreMediaData() {
                if self.writer.status() != objc2_av_foundation::AVAssetWriterStatus::Writing {
                    bail!("encoding failed: {}", failure(&self.writer));
                }
                if !self.copy_audio(None)? {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }

            let mut buffer = std::ptr::null_mut();
            let status = CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::from(&mut buffer),
            );
            let buffer = NonNull::new(buffer)
                .filter(|_| status == 0)
                .map(|buffer| CFRetained::from_raw(buffer))
                .context("out of memory for a video frame")?;

            let flags = CVPixelBufferLockFlags::empty();
            if CVPixelBufferLockBaseAddress(&buffer, flags) != 0 {
                bail!("a video frame could not be written");
            }
            let base = CVPixelBufferGetBaseAddress(&buffer) as *mut u8;
            let stride = CVPixelBufferGetBytesPerRow(&buffer);
            for (row, pixels) in bgra.chunks_exact(width * 4).enumerate() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), base.add(row * stride), width * 4);
            }
            CVPixelBufferUnlockBaseAddress(&buffer, flags);

            let time = CMTime::with_seconds(time, 60_000);
            if !self
                .adaptor
                .appendPixelBuffer_withPresentationTime(&buffer, time)
            {
                bail!("encoding failed: {}", failure(&self.writer));
            }
        }
        Ok(())
    }

    /// Writes the next piece of sound, if the file is ready for it and it starts no later
    /// than `until` seconds into the video. Returns whether it wrote one.
    fn copy_audio(&mut self, until: Option<f64>) -> Result<bool> {
        let Some(audio) = &mut self.audio else {
            return Ok(false);
        };
        // SAFETY: As in `create`.
        unsafe {
            if audio.finished {
                return Ok(false);
            }
            if audio.pending.is_none() {
                audio.pending = audio.output.copyNextSampleBuffer();
            }
            let Some(sample) = &audio.pending else {
                // The file takes no more frames while it expects sound to go with them.
                audio.input.markAsFinished();
                audio.reader.cancelReading();
                audio.finished = true;
                return Ok(false);
            };
            let time = sample.presentation_time_stamp().seconds();
            if until.is_some_and(|until| time > until) || !audio.input.isReadyForMoreMediaData() {
                return Ok(false);
            }
            if !audio.input.appendSampleBuffer(sample) {
                bail!("the sound could not be written: {}", failure(&self.writer));
            }
            audio.pending = None;
            Ok(true)
        }
    }

    /// Completes the file.
    pub fn finish(mut self) -> Result<()> {
        // SAFETY: As in `create`.
        unsafe {
            self.input.markAsFinished();
            // The sound that plays with the last frames, and any that runs on after them.
            let mut waiting_since = Instant::now();
            loop {
                if self.copy_audio(None)? {
                    waiting_since = Instant::now();
                } else if self.audio.as_ref().is_none_or(|audio| audio.finished) {
                    break;
                } else if self.writer.status() != objc2_av_foundation::AVAssetWriterStatus::Writing
                    || waiting_since.elapsed() > Duration::from_secs(30)
                {
                    bail!("the sound could not be written: {}", failure(&self.writer));
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            if let (Some(end), true) = (self.end, self.audio.is_some()) {
                // Sound comes in pieces, and the last of them may run on past the end.
                self.writer
                    .endSessionAtSourceTime(CMTime::with_seconds(end, 60_000));
            }
            #[allow(deprecated)]
            if !self.writer.finishWriting() {
                bail!("the file could not be completed: {}", failure(&self.writer));
            }
        }
        Ok(())
    }

    /// Stops and deletes the file.
    pub fn cancel(self) {
        // SAFETY: As in `create`.
        unsafe { self.writer.cancelWriting() };
    }
}

fn dictionary(entries: &[(&NSString, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys = entries.iter().map(|(key, _)| *key).collect::<Vec<_>>();
    let values = entries.iter().map(|(_, value)| *value).collect::<Vec<_>>();
    NSDictionary::from_slices(&keys, &values)
}

unsafe fn failure(writer: &AVAssetWriter) -> String {
    unsafe { writer.error() }
        .map(|error| error.localizedDescription().to_string())
        .unwrap_or_else(|| "unknown error".into())
}

/// How long the sound of a file is, in seconds.
#[cfg(test)]
pub fn audio_seconds(path: &Path) -> Option<f64> {
    // SAFETY: As in `Video::open`.
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let track = asset.tracksWithMediaType(AVMediaTypeAudio?).firstObject()?;
        Some(track.timeRange().duration.seconds())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_follows_the_sound() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        // Silence for a second, a tone for half of one, then the tone at a quarter of that.
        let loudness = Loudness::read(&fixtures.join("beep.mp4")).unwrap();
        assert!(loudness.at(0.5) < 0.01, "{}", loudness.at(0.5));
        assert!(loudness.at(1.25) > 0.95, "{}", loudness.at(1.25));
        let quiet = loudness.at(1.75);
        assert!((quiet - 0.25).abs() < 0.03, "{quiet}");
        assert_eq!(loudness.at(60.0), 0.0, "past the end");
        // A picture has no sound.
        assert!(Loudness::read(&fixtures.join("picture.png")).is_none());
    }

    #[test]
    fn written_frames_can_be_read_back() {
        let path = std::env::temp_dir().join(format!("shader-lab-{}.mp4", std::process::id()));
        std::fs::remove_file(&path).ok();
        let (width, height) = (64, 48);

        let mut writer = Writer::create(&path, width, height, 30.0, None, (None, None)).unwrap();
        for index in 0..10u8 {
            // Solid blue, then solid red.
            let pixel = if index < 5 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            let frame = pixel.repeat((width * height) as usize);
            writer.append(&frame, f64::from(index) / 30.0).unwrap();
        }
        writer.finish().unwrap();

        let mut video = Video::open(&path).unwrap();
        let frames = std::iter::from_fn(|| video.next_frame()).collect::<Vec<_>>();
        assert_eq!(frames.len(), 10);
        assert_eq!(frames[0].size(), (width, height));
        let center = |frame: &Frame| {
            frame
                .with_bytes(|bytes, stride| {
                    let at = (height / 2 * stride + width / 2 * 4) as usize;
                    [bytes[at], bytes[at + 1], bytes[at + 2]]
                })
                .unwrap()
        };
        let [blue, _, red] = center(&frames[0]);
        assert!(blue > 200 && red < 50, "the first frame is not blue");
        let [blue, _, red] = center(&frames[9]);
        assert!(red > 200 && blue < 50, "the last frame is not red");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn sound_is_copied_from_the_source() {
        // Four seconds of test pattern with a tone: long enough that the file stops taking
        // frames until it is given the sound that goes with them.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone.mp4");
        let path =
            std::env::temp_dir().join(format!("shader-lab-sound-{}.mp4", std::process::id()));
        std::fs::remove_file(&path).ok();
        let (width, height) = (640, 360);

        let mut writer =
            Writer::create(&path, width, height, 30.0, Some(&source), (None, None)).unwrap();
        let frame = [0u8, 0, 0, 255].repeat((width * height) as usize);
        // A second more of frames than there is sound, which must not hold up the end.
        for index in 0..150u8 {
            writer.append(&frame, f64::from(index) / 30.0).unwrap();
        }
        writer.finish().unwrap();

        let seconds = audio_seconds(&path).expect("the file has no sound");
        assert!(
            (3.9..4.2).contains(&seconds),
            "the sound is {seconds} s long"
        );
        assert_eq!(audio_seconds(&source).map(f64::round), Some(4.0));
        std::fs::remove_file(&path).ok();
    }
}
