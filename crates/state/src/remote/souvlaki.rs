use std::ffi::c_void;
use std::time::Duration;

use anyhow::{Result, anyhow};
use gpui::App;
use music::Track;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use tokio::sync::mpsc;

use super::{BUS_NAME, Command, DISPLAY_NAME};
use crate::{PlaybackState, Repeat};

const SEEK_STEP: Duration = Duration::from_secs(5);

/// The macOS Now Playing center or the Windows transport controls, through `souvlaki`, which
/// has no shuffle, repeat or volume there.
pub struct Controls {
    controls: MediaControls,
    /// Whether the last published state was playing, so iOS can republish the
    /// playback rate after metadata replaces the Now Playing dictionary and
    /// reactivate the audio session only on a transition into playback.
    #[cfg(target_os = "ios")]
    playing: bool,
    /// The display of the same Windows transport controls `souvlaki` drives. Souvlaki keeps the
    /// last cover when a track arrives without one, so it is cleared here.
    #[cfg(target_os = "windows")]
    display: Option<windows::Media::SystemMediaTransportControlsDisplayUpdater>,
}

impl Controls {
    pub fn new(
        hwnd: Option<*mut c_void>,
        commands: mpsc::UnboundedSender<Command>,
        _cx: &mut App,
    ) -> Result<Self> {
        let config = PlatformConfig {
            dbus_name: BUS_NAME,
            display_name: DISPLAY_NAME,
            hwnd,
        };
        let mut controls = MediaControls::new(config).map_err(|error| anyhow!("{error:?}"))?;
        if let Err(error) = controls.attach(move |event| {
            // iOS deactivates the audio session while the app sits paused in
            // the background (and after an interruption). A control-center
            // play then reached the engine with an inactive session and made
            // no sound, so the session is reactivated here, synchronously in
            // the command handler, before the queued command resumes playback.
            #[cfg(target_os = "ios")]
            if !matches!(event, MediaControlEvent::Pause | MediaControlEvent::Stop) {
                reactivate_audio_session();
            }
            if let Some(command) = command(event) {
                commands.send(command).ok();
            }
        }) {
            log::warn!("remote: cannot listen for media keys: {error:?}");
        }
        Ok(Self {
            controls,
            #[cfg(target_os = "ios")]
            playing: false,
            #[cfg(target_os = "windows")]
            display: hwnd.and_then(|hwnd| match display(hwnd) {
                Ok(display) => Some(display),
                Err(error) => {
                    log::warn!("remote: cannot reach the transport controls display: {error}");
                    None
                }
            }),
        })
    }

    /// Publishes `track` with `cover`, a `file://` path or a url. Without a cover the widget shows
    /// none rather than the previous track's.
    pub fn describe(&mut self, track: Option<&Track>, cover: Option<&str>, _cx: &App) {
        let metadata = match track {
            Some(track) => MediaMetadata {
                title: Some(&track.name),
                artist: Some(&track.artists),
                album: Some(&track.album),
                duration: Some(track.duration),
                cover_url: cover,
            },
            None => MediaMetadata::default(),
        };
        #[cfg(target_os = "windows")]
        if metadata.cover_url.is_none()
            && let Some(display) = &self.display
            && let Err(error) = display.SetThumbnail(None)
        {
            log::warn!("remote: cannot clear the cover: {error}");
        }
        if let Err(error) = self.controls.set_metadata(metadata) {
            log::warn!("remote: cannot publish the current track: {error:?}");
        }
        // souvlaki replaces the whole Now Playing dictionary with the
        // metadata, which drops the playback rate published below.
        #[cfg(target_os = "ios")]
        publish_playback_rate(self.playing);
    }

    pub fn set_playback(&mut self, state: &PlaybackState, at: Duration) {
        let progress = Some(MediaPosition(at));
        let playback = match state {
            PlaybackState::Playing | PlaybackState::Loading => MediaPlayback::Playing { progress },
            PlaybackState::Paused => MediaPlayback::Paused { progress },
            PlaybackState::Idle | PlaybackState::Failed(_) => MediaPlayback::Stopped,
        };
        if let Err(error) = self.controls.set_playback(playback) {
            log::warn!("remote: cannot publish playback state: {error:?}");
        }
        #[cfg(target_os = "ios")]
        {
            let playing = matches!(state, PlaybackState::Playing | PlaybackState::Loading);
            // souvlaki publishes the state and elapsed time but never the
            // playback rate. Without it iOS does not treat the paused track
            // as resumable from the control center and its clock runs on.
            publish_playback_rate(playing);
            if playing && !self.playing {
                reactivate_audio_session();
            }
            self.playing = playing;
        }
    }

    pub fn seeked(&mut self, _at: Duration) {}

    pub fn set_volume(&mut self, _level: f64) {}

    pub fn set_shuffle(&mut self, _on: bool) {}

    pub fn set_repeat(&mut self, _repeat: Repeat) {}
}

/// Reactivates the playback-category audio session the iOS entry point
/// configured at launch. iOS deactivates it while the app is paused in the
/// background and when an interruption ends, and a stream restarted against
/// an inactive session stays silent.
#[cfg(target_os = "ios")]
fn reactivate_audio_session() {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    let Some(class) = AnyClass::get(c"AVAudioSession") else {
        return log::warn!("remote: AVAudioSession class is missing");
    };
    unsafe {
        let session: *mut AnyObject = msg_send![class, sharedInstance];
        if session.is_null() {
            return log::warn!("remote: AVAudioSession sharedInstance is null");
        }
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let active: bool = msg_send![session, setActive: true, error: &mut error];
        log::info!("remote: audio session reactivated={active}");
    }
}

/// Publishes `MPNowPlayingInfoPropertyPlaybackRate` (and the default rate)
/// alongside the state and elapsed time souvlaki already publishes, keeping
/// the rest of the Now Playing dictionary as it stands.
#[cfg(target_os = "ios")]
fn publish_playback_rate(playing: bool) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    unsafe extern "C" {
        static MPNowPlayingInfoPropertyPlaybackRate: *mut AnyObject;
        static MPNowPlayingInfoPropertyDefaultPlaybackRate: *mut AnyObject;
    }

    let (Some(center_class), Some(number_class)) = (
        AnyClass::get(c"MPNowPlayingInfoCenter"),
        AnyClass::get(c"NSNumber"),
    ) else {
        return log::warn!("remote: Now Playing classes are missing");
    };
    unsafe {
        let center: *mut AnyObject = msg_send![center_class, defaultCenter];
        if center.is_null() {
            return;
        }
        let current: *mut AnyObject = msg_send![center, nowPlayingInfo];
        if current.is_null() {
            return;
        }
        let info: *mut AnyObject = msg_send![current, mutableCopy];
        if info.is_null() {
            return;
        }
        let rate: *mut AnyObject =
            msg_send![number_class, numberWithDouble: if playing { 1.0 } else { 0.0 }];
        if rate.is_null()
            || MPNowPlayingInfoPropertyPlaybackRate.is_null()
            || MPNowPlayingInfoPropertyDefaultPlaybackRate.is_null()
        {
            let _: () = msg_send![info, release];
            return;
        }
        let _: () =
            msg_send![info, setObject: &*rate, forKey: &*MPNowPlayingInfoPropertyPlaybackRate];
        let default_rate: *mut AnyObject = msg_send![number_class, numberWithDouble: 1.0];
        let _: () = msg_send![
            info,
            setObject: &*default_rate,
            forKey: &*MPNowPlayingInfoPropertyDefaultPlaybackRate
        ];
        let _: () = msg_send![center, setNowPlayingInfo: &*info];
        // mutableCopy hands back a retained dictionary.
        let _: () = msg_send![info, release];
    }
}

fn command(event: MediaControlEvent) -> Option<Command> {
    Some(match event {
        MediaControlEvent::Play => Command::Play,
        MediaControlEvent::Pause | MediaControlEvent::Stop => Command::Pause,
        MediaControlEvent::Toggle => Command::Toggle,
        MediaControlEvent::Next => Command::Next,
        MediaControlEvent::Previous => Command::Previous,
        MediaControlEvent::SetPosition(MediaPosition(at)) => Command::Seek(at),
        MediaControlEvent::Seek(direction) => step(direction, SEEK_STEP),
        MediaControlEvent::SeekBy(direction, by) => step(direction, by),
        MediaControlEvent::SetVolume(level) => Command::Volume(level),
        _ => return None,
    })
}

/// The display updater of the transport controls that belong to the window `hwnd`. Windows
/// hands out one set per window, so this is the one `souvlaki` updates.
#[cfg(target_os = "windows")]
fn display(
    hwnd: *mut c_void,
) -> windows::core::Result<windows::Media::SystemMediaTransportControlsDisplayUpdater> {
    use windows::Media::SystemMediaTransportControls;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

    let interop = windows::core::factory::<
        SystemMediaTransportControls,
        ISystemMediaTransportControlsInterop,
    >()?;
    let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(HWND(hwnd)) }?;
    controls.DisplayUpdater()
}

fn step(direction: SeekDirection, by: Duration) -> Command {
    match direction {
        SeekDirection::Forward => Command::Forward(by),
        SeekDirection::Backward => Command::Back(by),
    }
}
