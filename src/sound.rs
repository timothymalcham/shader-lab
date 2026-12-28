//! The sound of the video in the preview, played by the system's player on the main thread
//! and kept in step with the picture, whose clock the renderer keeps.

use objc2::{MainThreadMarker, rc::Retained};
use objc2_av_foundation::{
    AVMediaTypeAudio, AVMutableComposition, AVPlayer, AVPlayerItem, AVPlayerItemStatus,
    AVPlayerStatus, AVURLAsset,
};
use objc2_core_media::{CMClock, CMTime, kCMTimeInvalid};
use objc2_foundation::{NSString, NSURL};
use std::{path::Path, time::Instant};

/// How far the sound may be from the picture before it is put right, in seconds. Less than
/// this is not heard as being out of step.
const OUT_OF_STEP: f64 = 0.05;

pub struct Player {
    player: Retained<AVPlayer>,
    main_thread: MainThreadMarker,
    /// Whether there is sound to play.
    loaded: bool,
    /// Where in the video the picture was, and when, if the video is playing.
    playing: Option<(f64, Instant)>,
    muted: bool,
    /// Where in the video the sound stops, in seconds, if before its own end.
    end: Option<f64>,
}

impl Player {
    pub fn new(main_thread: MainThreadMarker) -> Self {
        // SAFETY: The player is made and used on the main thread only.
        let player = unsafe {
            let player = AVPlayer::new(main_thread);
            // The picture does not wait for the sound, so the sound starts when it is told.
            // Starting at a given moment is not allowed otherwise.
            player.setAutomaticallyWaitsToMinimizeStalling(false);
            player
        };
        Self {
            player,
            main_thread,
            loaded: false,
            playing: None,
            muted: false,
            end: None,
        }
    }

    /// Takes the sound of the video at `path`, or none.
    pub fn open(&mut self, path: Option<&Path>) {
        self.playing = None;
        // SAFETY: As in `new`. The asset is read as `video` reads it.
        let item = path.and_then(|path| unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            #[allow(deprecated)]
            let track = asset.tracksWithMediaType(AVMediaTypeAudio?).firstObject()?;
            // The sound alone, at its own place in time, so that no picture is decoded
            // only to be thrown away.
            let sound = AVMutableComposition::composition();
            let range = track.timeRange();
            sound
                .addMutableTrackWithMediaType_preferredTrackID(AVMediaTypeAudio?, 0)?
                .insertTimeRange_ofTrack_atTime_error(range, &track, range.start)
                .ok()?;
            Some(AVPlayerItem::playerItemWithAsset(&sound, self.main_thread))
        });
        self.loaded = item.is_some();
        // SAFETY: As in `new`.
        unsafe {
            self.player.pause();
            self.player
                .replaceCurrentItemWithPlayerItem(item.as_deref());
        }
        self.set_end(self.end);
    }

    /// Has the sound stop `end` seconds into the video, or play to its own end. It starts
    /// again when the picture does.
    pub fn set_end(&mut self, end: Option<f64>) {
        self.end = end;
        let player = &self.player;
        // SAFETY: As in `new`. Exceptions are caught as in `keep_step`.
        objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
            if let Some(item) = player.currentItem() {
                item.setForwardPlaybackEndTime(match end {
                    Some(end) => CMTime::with_seconds(end, 48_000),
                    None => kCMTimeInvalid,
                });
            }
        }))
        .ok();
    }

    /// Follows the picture, which was `at` seconds into the video at the moment `when`, or
    /// stops with it. Returns whether that is done: if not, [`Player::keep_step`] is to be
    /// called again shortly.
    pub fn follow(&mut self, playing: Option<(f64, Instant)>) -> bool {
        self.playing = playing;
        self.keep_step()
    }

    pub fn set_muted(&mut self, muted: bool) -> bool {
        self.muted = muted;
        self.keep_step()
    }

    /// Puts the sound where the picture is, if it is not there. Returns whether it could:
    /// a player that has just been given its sound is not ready to play it yet.
    pub fn keep_step(&mut self) -> bool {
        let player = &self.player;
        let playing = self.playing.filter(|_| self.loaded && !self.muted);
        // The player raises exceptions for what it cannot do, and one that is not caught
        // ends the app. Sound that does not play is the lesser loss.
        // SAFETY: As in `new`.
        let kept = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
            let Some((at, when)) = playing else {
                player.pause();
                return true;
            };
            let ready = player.status() == AVPlayerStatus::ReadyToPlay
                && player
                    .currentItem()
                    .is_some_and(|item| item.status() == AVPlayerItemStatus::ReadyToPlay);
            if !ready {
                // Sound that cannot be played at all is not waited for.
                return player.status() == AVPlayerStatus::Failed
                    || player
                        .currentItem()
                        .is_none_or(|item| item.status() == AVPlayerItemStatus::Failed);
            }
            let picture = at + when.elapsed().as_secs_f64();
            let sound = player.currentTime().seconds();
            if player.rate() != 0.0 && (sound - picture).abs() < OUT_OF_STEP {
                return true;
            }
            player.setRate_time_atHostTime(
                1.0,
                CMTime::with_seconds(picture, 48_000),
                CMClock::host_time_clock().time(),
            );
            true
        }));
        match kept {
            Ok(kept) => kept,
            Err(_) => {
                self.loaded = false;
                true
            }
        }
    }
}
