//! Hardware video decoding through AVFoundation. Frames come out as BGRA pixel buffers.

use anyhow::{Context as _, Result, anyhow, bail};
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderOutput, AVAssetReaderStatus, AVAssetReaderTrackOutput,
    AVAssetReaderVideoCompositionOutput, AVAssetTrack, AVMediaTypeVideo, AVURLAsset,
    AVVideoComposition,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};
use std::path::Path;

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
}

impl Video {
    pub fn open(path: &Path) -> Result<Self> {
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

            let (reader, output) = start_reading(&asset, &track, composition.as_deref())?;
            Ok(Self {
                frame_rate: track.nominalFrameRate(),
                asset,
                track,
                composition,
                reader,
                output,
            })
        }
    }

    /// Starts decoding from the first frame again.
    pub fn rewind(&mut self) -> Result<()> {
        // SAFETY: As in `open`.
        unsafe {
            self.reader.cancelReading();
            let (reader, output) =
                start_reading(&self.asset, &self.track, self.composition.as_deref())?;
            self.reader = reader;
            self.output = output;
        }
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
                    return Some(Frame {
                        time: sample.presentation_time_stamp().seconds(),
                        buffer,
                    });
                }
            }
        }
    }
}

unsafe fn start_reading(
    asset: &AVURLAsset,
    track: &AVAssetTrack,
    composition: Option<&AVVideoComposition>,
) -> Result<(Retained<AVAssetReader>, Retained<AVAssetReaderOutput>)> {
    unsafe {
        let reader = AVAssetReader::assetReaderWithAsset_error(asset)
            .map_err(|error| anyhow!("{}", error.localizedDescription()))?;

        // SAFETY: CFString and NSString are toll-free bridged.
        let format_key = &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString);
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let format: &AnyObject = &format;
        let settings = NSDictionary::from_slices(&[format_key], &[format]);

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
