use std::ffi::c_void;
#[cfg(target_os = "ios")]
use std::sync::Arc;
#[cfg(target_os = "ios")]
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// The same fact shared with the interruption observer, which runs on
    /// a notification queue and cannot borrow these controls.
    #[cfg(target_os = "ios")]
    playing_shared: Arc<AtomicBool>,
    /// The interruption and route-change observer tokens, kept so the
    /// observations live as long as the controls do.
    #[cfg(target_os = "ios")]
    _session_observers: Vec<SessionObserver>,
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
        #[cfg(target_os = "ios")]
        let playing_shared = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "ios")]
        let session_observers = observe_audio_session(commands.clone(), &playing_shared);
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
            #[cfg(target_os = "ios")]
            playing_shared,
            #[cfg(target_os = "ios")]
            _session_observers: session_observers,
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
            self.playing_shared.store(playing, Ordering::Relaxed);
        }
    }

    pub fn seeked(&mut self, _at: Duration) {}

    pub fn set_volume(&mut self, _level: f64) {}

    pub fn set_shuffle(&mut self, _on: bool) {}

    pub fn set_repeat(&mut self, _repeat: Repeat) {}
}

/// An `NSNotificationCenter` observer token, retained for its lifetime.
#[cfg(target_os = "ios")]
type SessionObserver =
    objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>;

/// What an audio-session interruption notification asks playback to do.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
enum InterruptionAction {
    /// The interruption began while playing: pause and remember to resume.
    Pause,
    /// The interruption ended with the system's should-resume option.
    Resume,
    /// The interruption ended without should-resume: stay honestly paused.
    StayPaused,
    Ignore,
}

/// Decides the action for an `AVAudioSessionInterruptionNotification`.
///
/// The raw `AVAudioSessionInterruptionType` values run counter to the
/// usual order: ended is 0 and began is 1. Reading them the other way
/// round meant the began pause never fired, so the player kept showing
/// itself playing over a stream the system had already silenced. The
/// ended options carry `AVAudioSessionInterruptionOptionShouldResume`
/// in bit 0.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
fn interruption_action(
    kind: Option<usize>,
    options: Option<usize>,
    playing: bool,
    resume_wanted: bool,
) -> InterruptionAction {
    const INTERRUPTION_ENDED: usize = 0;
    const INTERRUPTION_BEGAN: usize = 1;
    const SHOULD_RESUME: usize = 1;
    match kind {
        Some(INTERRUPTION_BEGAN) if playing => InterruptionAction::Pause,
        Some(INTERRUPTION_ENDED) if resume_wanted => {
            match options.is_some_and(|options| options & SHOULD_RESUME != 0) {
                true => InterruptionAction::Resume,
                false => InterruptionAction::StayPaused,
            }
        }
        _ => InterruptionAction::Ignore,
    }
}

/// Watches the audio session for interruptions and route changes.
///
/// Another app starting playback (a video, say) interrupts the session:
/// iOS silences this app and hands Now Playing to the other app, but
/// nothing told the playback state, so the player still showed itself
/// playing over a stopped stream and the control center had no Sonora to
/// resume. Pausing on the interruption keeps the state honest, and when
/// the interruption ends with the system's should-resume option the
/// session is reactivated and playback resumes, which is also what takes
/// Now Playing back. Without that option the track stays paused, ready
/// for one press in the app instead of a pause-then-play. A route change
/// that removes the output device (headphones unplugged) pauses the same
/// way, without the automatic resume.
#[cfg(target_os = "ios")]
fn observe_audio_session(
    commands: mpsc::UnboundedSender<Command>,
    playing: &Arc<AtomicBool>,
) -> Vec<SessionObserver> {
    use std::ptr::NonNull;

    use objc2_foundation::{NSNotification, NSNotificationCenter, NSString};

    // AVAudioSessionRouteChangeReasonOldDeviceUnavailable.
    const OLD_DEVICE_UNAVAILABLE: usize = 2;

    let resume = Arc::new(AtomicBool::new(false));
    let center = NSNotificationCenter::defaultCenter();
    let mut observers = Vec::new();

    let block = {
        let commands = commands.clone();
        let playing = playing.clone();
        let resume = resume.clone();
        block2::RcBlock::new(move |notification: NonNull<NSNotification>| {
            let Some(info) = (unsafe { notification.as_ref() }).userInfo() else {
                return;
            };
            let kind = user_info_number(&info, "AVAudioSessionInterruptionTypeKey");
            let options = user_info_number(&info, "AVAudioSessionInterruptionOptionKey");
            log::info!("remote: audio session interruption type={kind:?} options={options:?}");
            let wanted = resume.load(Ordering::Relaxed);
            match interruption_action(kind, options, playing.load(Ordering::Relaxed), wanted) {
                InterruptionAction::Pause => {
                    resume.store(true, Ordering::Relaxed);
                    commands.send(Command::Pause).ok();
                }
                InterruptionAction::Resume => {
                    resume.store(false, Ordering::Relaxed);
                    reactivate_audio_session();
                    commands.send(Command::Play).ok();
                }
                InterruptionAction::StayPaused => {
                    resume.store(false, Ordering::Relaxed);
                    // The system did not ask for a resume, so playback stays
                    // paused. Pause again in case the began pause raced the
                    // state update, and republish the paused Now Playing
                    // info so the control center offers Sonora for one
                    // press instead of leaving the other app's entry (or a
                    // playing display over a stopped stream) behind.
                    commands.send(Command::Pause).ok();
                    publish_playback_rate(false);
                }
                InterruptionAction::Ignore => {}
            }
        })
    };
    let name = NSString::from_str("AVAudioSessionInterruptionNotification");
    observers.push(unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(&name), None, None, &block)
    });

    let block = {
        let playing = playing.clone();
        block2::RcBlock::new(move |notification: NonNull<NSNotification>| {
            let Some(info) = (unsafe { notification.as_ref() }).userInfo() else {
                return;
            };
            let reason = user_info_number(&info, "AVAudioSessionRouteChangeReasonKey");
            log::info!("remote: audio session route change reason={reason:?}");
            if reason == Some(OLD_DEVICE_UNAVAILABLE) && playing.load(Ordering::Relaxed) {
                resume.store(false, Ordering::Relaxed);
                commands.send(Command::Pause).ok();
            }
        })
    };
    let name = NSString::from_str("AVAudioSessionRouteChangeNotification");
    observers.push(unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(&name), None, None, &block)
    });

    observers
}

/// Reads an `NSNumber` out of a notification's user info by its
/// AVFoundation key name, which is the key's own string value.
#[cfg(target_os = "ios")]
fn user_info_number(info: &objc2_foundation::NSDictionary, key: &str) -> Option<usize> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    let key = NSString::from_str(key);
    unsafe {
        let value: *mut AnyObject = msg_send![info, objectForKey: &*key];
        if value.is_null() {
            return None;
        }
        let number: usize = msg_send![value, unsignedIntegerValue];
        Some(number)
    }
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

#[cfg(test)]
mod tests {
    use super::{InterruptionAction, interruption_action};

    #[test]
    fn interruption_began_is_one_and_pauses_playback() {
        assert_eq!(
            interruption_action(Some(1), None, true, false),
            InterruptionAction::Pause
        );
        assert_eq!(
            interruption_action(Some(1), None, false, false),
            InterruptionAction::Ignore
        );
    }

    #[test]
    fn interruption_ended_is_zero_and_honours_should_resume() {
        assert_eq!(
            interruption_action(Some(0), Some(1), false, true),
            InterruptionAction::Resume
        );
        // The shape seen on device after another app's video: ended with
        // no should-resume option, so playback stays paused for one press.
        assert_eq!(
            interruption_action(Some(0), Some(0), false, true),
            InterruptionAction::StayPaused
        );
        assert_eq!(
            interruption_action(Some(0), Some(0), false, false),
            InterruptionAction::Ignore
        );
    }
}
