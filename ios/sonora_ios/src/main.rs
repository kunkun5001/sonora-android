//! iOS bring-up entry point for Sonora.
//!
//! Mirrors the Android entry (`android/gpui_android/src/sonora_app.rs`): the
//! same provider registration and root view, launched through the vendored
//! `gpui_platform_ios` backend instead of `gpui_platform`, whose
//! `current_platform()` has no iOS backend in the sonorahq/gpui fork.
//!
//! The portrait UI runs as on Android. Background playback goes through an
//! AVAudioSession playback category (the `audio` background mode is in
//! Info.plist) and lock-screen controls through the shared souvlaki remote
//! path; cookie sign-ins run in a WKWebView window (the `webview` crate's
//! iOS backend), while OAuth pages open in the system browser. Document
//! picking is a later stage.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::Write as _;
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{
    App, Application, AssetSource, ClipboardItem, Context, Entity, IntoElement, Render,
    SharedString, Window, WindowOptions, div, prelude::*, px,
};
use music::LyricsProvider;
use router::Screen;
use state::{Io, Sonora};
use ui::ActiveTheme as _;
use views::Root;

const APP_ICON_SVG: &[u8] = include_bytes!("../../../../sonora-src/assets/macos/sonora.svg");
const INTER_BOLD: &[u8] = include_bytes!("../../../../sonora-src/assets/fonts/Inter-Bold.ttf");
const INTER_ITALIC: &[u8] = include_bytes!("../../../../sonora-src/assets/fonts/Inter-Italic.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../../../../sonora-src/assets/fonts/Inter-Medium.ttf");
const INTER_REGULAR: &[u8] =
    include_bytes!("../../../../sonora-src/assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] =
    include_bytes!("../../../../sonora-src/assets/fonts/Inter-Semibold.ttf");

/// Recent log lines, shown by the in-app log overlay. Device verification
/// happens through a friend's iPhone, so logs have to be readable and
/// copyable from inside the app.
static LOG_LINES: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
const LOG_CAPACITY: usize = 400;

fn log_lines() -> &'static Mutex<VecDeque<String>> {
    LOG_LINES.get_or_init(|| Mutex::new(VecDeque::new()))
}

struct CaptureLogger;

impl log::Log for CaptureLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("{} {}: {}", record.level(), record.target(), record.args());
        if let Ok(mut lines) = log_lines().lock() {
            if lines.len() >= LOG_CAPACITY {
                lines.pop_front();
            }
            lines.push_back(line.clone());
        }
        if let Some(mut file) = log_file() {
            let _ = writeln!(file, "{line}");
        }
    }

    fn flush(&self) {}
}

fn log_file() -> Option<std::sync::MutexGuard<'static, std::io::BufWriter<std::fs::File>>> {
    static FILE: OnceLock<Option<Mutex<std::io::BufWriter<std::fs::File>>>> = OnceLock::new();
    FILE.get_or_init(|| {
        let path = dirs::home_dir()?.join("Documents").join("sonora-ios.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()?;
        Some(Mutex::new(std::io::BufWriter::new(file)))
    })
    .as_ref()
    .and_then(|file| file.lock().ok())
}

fn install_logger() {
    static LOGGER: CaptureLogger = CaptureLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == "brand/sonora.svg" {
            return Ok(Some(Cow::Borrowed(APP_ICON_SVG)));
        }
        Ok(icons::asset(path).map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        <icons::Assets as AssetSource>::list(&icons::Assets, path)
    }
}

fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(INTER_REGULAR),
        Cow::Borrowed(INTER_MEDIUM),
        Cow::Borrowed(INTER_SEMIBOLD),
        Cow::Borrowed(INTER_BOLD),
        Cow::Borrowed(INTER_ITALIC),
    ])
}

/// Opens a sign-in page in the system browser. Registered with `music` so
/// OAuth flows leave the app the way they do on Android; the loopback
/// redirect listener's survival across the Safari round-trip is unverified.
#[cfg(target_os = "ios")]
fn open_url(url: &str) {
    use objc2_foundation::{NSDictionary, NSString, NSURL};
    use objc2_ui_kit::UIApplication;

    let Some(native_url) = NSURL::URLWithString(&NSString::from_str(url)) else {
        log::error!("sonora: cannot parse sign-in URL: {url}");
        return;
    };
    // SAFETY: sign-in prompts are raised from the UI thread.
    let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
    let app = UIApplication::sharedApplication(mtm);
    unsafe {
        app.openURL_options_completionHandler(&native_url, &NSDictionary::new(), None);
    }
}

#[cfg(not(target_os = "ios"))]
fn open_url(url: &str) {
    log::warn!("sonora: browser opener is iOS-only, ignoring {url}");
}

/// Puts the audio session in the playback category and activates it, which
/// is what lets playback continue in the background (with the `audio`
/// background mode) and past the silent switch. Raw messages keep this free
/// of an AVFoundation binding crate; the framework is linked directly.
#[cfg(target_os = "ios")]
fn configure_audio_session() {
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    use objc2::msg_send;
    use objc2::runtime::AnyClass;
    use objc2_foundation::NSString;

    let Some(class) = AnyClass::get(c"AVAudioSession") else {
        log::error!("sonora: AVAudioSession class is missing");
        return;
    };
    unsafe {
        let session: *mut objc2::runtime::AnyObject = msg_send![class, sharedInstance];
        if session.is_null() {
            log::error!("sonora: AVAudioSession sharedInstance is null");
            return;
        }
        // AVAudioSessionCategoryPlayback is the string "AVAudioSessionCategoryPlayback".
        let category = NSString::from_str("AVAudioSessionCategoryPlayback");
        let mut error: *mut objc2::runtime::AnyObject = std::ptr::null_mut();
        let set: bool = msg_send![session, setCategory: &*category, error: &mut error];
        if !set {
            log::error!("sonora: cannot set the audio session category");
            return;
        }
        let active: bool = msg_send![session, setActive: true, error: &mut error];
        log::info!("sonora: audio session playback category active={active}");
    }
}

#[cfg(not(target_os = "ios"))]
fn configure_audio_session() {}

/// A reqwest-backed GPUI HTTP client, as on Android: GPUI defaults to a null
/// client, which leaves artwork as placeholders.
mod http {
    use std::sync::Arc;
    use std::time::Duration;

    use futures::AsyncReadExt as _;
    use gpui::http_client::http::{HeaderValue, Response};
    use gpui::http_client::{AsyncBody, HttpClient, Request, Url};
    use tokio::runtime::Runtime;

    pub struct IosHttpClient {
        client: reqwest13::Client,
        runtime: Arc<Runtime>,
        user_agent: HeaderValue,
    }

    impl IosHttpClient {
        pub fn new() -> anyhow::Result<Self> {
            let runtime = Arc::new(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("sonora-http")
                    .enable_all()
                    .build()?,
            );
            let client = music::tls::preconfigure(reqwest13::Client::builder())
                .user_agent("sonora")
                .timeout(Duration::from_secs(30))
                .build()?;
            Ok(Self {
                client,
                runtime,
                user_agent: HeaderValue::from_static("sonora"),
            })
        }
    }

    impl HttpClient for IosHttpClient {
        fn user_agent(&self) -> Option<&HeaderValue> {
            Some(&self.user_agent)
        }

        fn proxy(&self) -> Option<&Url> {
            None
        }

        fn send(
            &self,
            request: Request<AsyncBody>,
        ) -> futures::future::BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
            let client = self.client.clone();
            let runtime = self.runtime.clone();

            Box::pin(async move {
                runtime
                    .spawn(async move {
                        let (parts, mut body) = request.into_parts();
                        let mut bytes = Vec::new();
                        body.read_to_end(&mut bytes).await?;

                        let incoming = client
                            .request(parts.method, parts.uri.to_string())
                            .headers(parts.headers)
                            .body(bytes)
                            .send()
                            .await
                            .map_err(|error| {
                                log::error!("ios http: request failed: {error}");
                                anyhow::Error::new(error)
                            })?;
                        let status = incoming.status();
                        let bytes = incoming.bytes().await?;

                        Ok::<_, anyhow::Error>(
                            Response::builder()
                                .status(status)
                                .body(AsyncBody::from(bytes.to_vec()))?,
                        )
                    })
                    .await?
            })
        }
    }
}

struct IosShell {
    root: Entity<Root>,
    show_log: bool,
}

impl Render for IosShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let insets = window.insets().effective();
        let theme = cx.theme();
        let log_panel = self.show_log.then(|| {
            let lines: Vec<String> = log_lines()
                .lock()
                .map(|lines| lines.iter().cloned().collect())
                .unwrap_or_default();
            let text = lines.join("\n");
            div()
                .absolute()
                .top(insets.top)
                .left_0()
                .right_0()
                .max_h(gpui::relative(0.6))
                .flex()
                .flex_col()
                .bg(theme.background)
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .child(div().text_color(theme.foreground).child("Sonora iOS log"))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(
                                    div()
                                        .id("ios-log-copy")
                                        .px_2()
                                        .text_color(theme.foreground)
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                text.clone(),
                                            ));
                                        }))
                                        .child("Copy"),
                                )
                                .child(
                                    div()
                                        .id("ios-log-close")
                                        .px_2()
                                        .text_color(theme.foreground)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_log = false;
                                            cx.notify();
                                        }))
                                        .child("Close"),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("ios-log-lines")
                        .overflow_y_scroll()
                        .px_3()
                        .pb_3()
                        .text_xs()
                        .text_color(theme.foreground)
                        .children(lines.into_iter().map(|line| div().child(line))),
                )
        });
        div()
            .size_full()
            // The inset padding stands outside the root, so paint it the page
            // colour: left clear it read as a black band under the tab bar,
            // where the foot material ends at the safe area.
            .bg(theme.background)
            .pt(insets.top)
            .pb(insets.bottom)
            .pl(insets.left)
            .pr(insets.right)
            .child(self.root.clone())
            // The band below the safe area carries the foot material itself
            // to the screen's edge, the same backdrop blur and near-opaque
            // tint the tab bar stands on, rather than flat page colour, so
            // the material reads as one piece past the home indicator.
            .when(insets.bottom > px(0.), |this| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(insets.bottom)
                        .backdrop_blur(px(18.))
                        .bg(theme.background.opacity(0.98)),
                )
            })
            .children(log_panel)
            .child(
                // Below the header row, clear of the account button it used
                // to cover in the top-right corner.
                div()
                    .absolute()
                    .top(insets.top + px(52.))
                    .right_2()
                    .id("ios-log-toggle")
                    .px_1p5()
                    .py_0p5()
                    .rounded_md()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.foreground)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_log = !this.show_log;
                        cx.notify();
                    }))
                    .child("log"),
            )
    }
}

fn main() {
    install_logger();
    log::info!("sonora: iOS entry point starting");
    configure_audio_session();
    music::set_browser_opener(open_url);

    // reqwest is built without a provider; Sonora's music stack expects ring
    // to be installed once before the first TLS client is created.
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();
    let http = match http::IosHttpClient::new() {
        Ok(http) => http,
        Err(error) => {
            log::error!("sonora: cannot start the HTTP client: {error:#}");
            return;
        }
    };

    let platform = gpui_platform_ios::current_platform(false);
    let app = Application::with_platform(platform)
        .with_http_client(Arc::new(http))
        .with_assets(Assets);
    app.run(|cx: &mut App| {
        if let Err(error) = load_fonts(cx) {
            log::error!("sonora: cannot load bundled fonts: {error:#}");
        }

        let io = match Io::new() {
            Ok(io) => io,
            Err(error) => {
                log::error!("sonora: cannot start the runtime: {error:#}");
                return;
            }
        };
        let database = storage::Database::standard();
        let spotify = Arc::new(spotify::SpotifyProvider::from_env());
        let providers: Vec<Arc<dyn music::MusicProvider>> = vec![
            spotify.clone(),
            Arc::new(apple::AppleProvider::new()),
            Arc::new(youtube::YouTubeProvider::new()),
            Arc::new(subsonic::SubsonicProvider::new()),
            Arc::new(deezer::DeezerProvider::new()),
            Arc::new(tidal::TidalProvider::new()),
            Arc::new(jellyfin::JellyfinProvider::new()),
            Arc::new(plex::PlexProvider::new()),
            Arc::new(soundcloud::SoundCloudProvider::new()),
        ];
        let local_provider: Arc<dyn music::MusicProvider> = Arc::new(local::LocalProvider::new(
            dirs::cache_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("sonora"),
            database.clone(),
            storage::Cache::standard(),
        ));
        let lyrics_http = music::tls::client();
        let lyrics: Vec<Arc<dyn LyricsProvider>> = vec![
            Arc::new(local::LocalLyrics),
            Arc::new(subsonic::SubsonicLyrics::new()),
            Arc::new(jellyfin::JellyfinLyrics::new()),
            Arc::new(plex::PlexLyrics::new()),
            Arc::new(spotify.lyrics()),
            Arc::new(youtube::YouTubeLyrics::new()),
            Arc::new(lyric_sources::lrcred::LrcRed::new(lyrics_http.clone())),
            Arc::new(lyric_sources::unison::Unison::new(lyrics_http.clone())),
            Arc::new(lyric_sources::lrclib::LrcLib::new(lyrics_http.clone())),
            Arc::new(lyric_sources::kugou::Kugou::new(lyrics_http.clone())),
            Arc::new(lyric_sources::netease::NetEase::new(lyrics_http.clone())),
            Arc::new(lyric_sources::genius::Genius::new(lyrics_http)),
        ];

        state::init(cx, io, database, providers, local_provider, lyrics);
        state::attach_remote(None, cx);

        let bound = Sonora::global(cx).settings.read(cx).keybinds().clone();
        cx.bind_keys(input::bindings(&bound, cx));

        let startup = Sonora::global(cx).settings.read(cx).startup().to_owned();
        let start = Screen::from_id(&startup)
            .unwrap_or(Screen::Home)
            .destination();
        router::init(start, cx);

        let (look, overrides, language, pack, stillness, pace, remembered) = {
            let settings = Sonora::global(cx).settings.read(cx);
            (
                settings.look(),
                settings.theme_overrides(),
                settings.language().to_owned(),
                settings.icons().to_owned(),
                settings.stillness(),
                settings.pace(),
                settings.system_theme(),
            )
        };
        i18n::set(i18n::resolve(&language));
        icons::set(&pack);
        ui::motion::apply(stillness, pace, cx);
        ui::refresh_primary_paste(cx);
        let reported = ui::ThemeKind::reported(cx);
        ui::ThemeKind::assume(reported);
        if reported != remembered {
            Sonora::global(cx)
                .settings
                .clone()
                .update(cx, |settings, cx| settings.set_system_theme(reported, cx));
        }
        ui::Theme::init(look, &overrides, cx);

        let session = Sonora::global(cx).session.clone();
        let restore_session = session.clone();
        let library_for_window = Sonora::global(cx).library.clone();
        let playback_for_window = Sonora::global(cx).playback.clone();
        let queue_for_window = Sonora::global(cx).queue.clone();

        let opening = cx.open_window(WindowOptions::default(), move |window, cx| {
            window.set_rem_size(cx.theme().font_size);
            let root = cx.new(|cx| {
                Root::new(
                    session,
                    library_for_window,
                    playback_for_window,
                    queue_for_window,
                    window,
                    cx,
                )
            });
            cx.new(|_| IosShell {
                root,
                show_log: false,
            })
        });
        cx.spawn(async move |_| {
            opening.await.expect("failed to open the iOS window");
        })
        .detach();

        restore_session.update(cx, |session, cx| session.restore(cx));
        cx.activate(true);
        log::info!("sonora: iOS window opened");
    });
}
