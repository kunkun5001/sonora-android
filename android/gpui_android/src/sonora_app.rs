//! Temporary bring-up entry point for the real Sonora UI.
//!
//! This lives in the platform crate behind the `sonora` feature so the same JNI/Activity
//! plumbing can launch either the hello-world demo or Sonora. The app-specific pieces that
//! eventually belong in their own Android crate are kept here for now.

use std::{borrow::Cow, cell::RefCell, sync::Arc};

use gpui::{
    App, Application, ApplicationHandle, AssetSource, Context, Entity, IntoElement, Render,
    SharedString, Window, WindowOptions, div, prelude::*,
};
use music::LyricsProvider;
use router::Screen;
use state::{Io, Sonora};
use ui::ActiveTheme as _;
use views::Root;

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

const INTER_BOLD: &[u8] = include_bytes!("../../../../sonora-src/assets/fonts/Inter-Bold.ttf");
const INTER_ITALIC: &[u8] = include_bytes!("../../../../sonora-src/assets/fonts/Inter-Italic.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../../../../sonora-src/assets/fonts/Inter-Medium.ttf");
const INTER_REGULAR: &[u8] =
    include_bytes!("../../../../sonora-src/assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] =
    include_bytes!("../../../../sonora-src/assets/fonts/Inter-SemiBold.ttf");

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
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

fn set_android_dirs() {
    let Some(files) = crate::java::files_dir() else {
        return;
    };
    let Some(cache) = crate::java::cache_dir() else {
        return;
    };
    // SAFETY: called on the UI thread before the app starts any worker threads.
    unsafe {
        std::env::set_var("HOME", &files);
        std::env::set_var("XDG_DATA_HOME", &files);
        std::env::set_var("XDG_CACHE_HOME", &cache);
        std::env::set_var("XDG_CONFIG_HOME", format!("{files}/config"));
    }
}

struct AndroidShell {
    root: Entity<Root>,
}

impl Render for AndroidShell {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let insets = window.insets().effective();
        div()
            .size_full()
            .pt(insets.top)
            .pb(insets.bottom)
            .pl(insets.left)
            .pr(insets.right)
            .child(self.root.clone())
    }
}

pub fn is_running() -> bool {
    APPLICATION.with(|slot| slot.borrow().is_some())
}

pub fn run() {
    set_android_dirs();
    // Sign-in pages (Spotify/Tidal/scrobble/Jellyfin) open through the
    // in-process Kotlin bridge; `am` subprocesses are denied on Horizon OS.
    music::set_browser_opener(crate::java::open_url);
    music::set_app_returner(crate::java::bring_to_front);
    music::set_device_name_provider(crate::java::device_name);
    // Local music can come from the device MediaStore index, read in place.
    music::set_media_audio_lister(crate::java::media_audio_files);
    // Cookie sign-ins (YouTube Music, Apple, SoundCloud, Deezer) run in a WebView
    // window instead of asking for a pasted cookie header.
    webview::set_android_backend(webview::AndroidBackend {
        open: |target, style| {
            crate::java::webview_open(
                &target.url,
                &target.title,
                target.script.as_deref(),
                style,
                target.shown,
                // A sign-in starts from a cleared store; a scripted or check window
                // keeps whatever session the last sign-in left.
                target.sign_in,
            )
        },
        closed: crate::java::webview_closed,
        host: crate::java::webview_host,
        cookies: crate::java::webview_cookies,
        load: crate::java::webview_load,
        run: crate::java::webview_run,
        close: crate::java::webview_close,
    });

    if is_running() {
        // A second Activity was created before the old one was destroyed (a quick
        // close-and-reopen). Keep the live application: its window adopts the new surface
        // when `surfaceCreated` arrives.
        log::info!("sonora: application already running, reusing the existing instance");
        return;
    }

    let platform = crate::current_platform(false).expect("failed to initialize Android platform");
    // reqwest is built without a provider; Sonora's music stack expects ring to be installed
    // once before the first TLS client is created.
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();
    let http = match crate::http::AndroidHttpClient::new() {
        Ok(http) => http,
        Err(error) => {
            log::error!("sonora: cannot start the HTTP client: {error:#}");
            return;
        }
    };
    let app = Application::with_platform(platform)
        .with_http_client(Arc::new(http))
        .with_assets(Assets);
    let handle = app.run_embedded(|cx: &mut App| {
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
        let local_provider: Arc<dyn music::MusicProvider> =
            Arc::new(local::LocalProvider::new(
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
        state::set_media_sink(Box::new(crate::android_media::AndroidMedia));
        state::attach_remote(None, cx);

        // The desktop entry point registers these in `sonora::actions`; the Android bring-up
        // skips that crate, so bind the editing keys here. Without them the synthesized
        // Backspace/Delete events never reach the focused field.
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
        // The platform seeds the device's own night mode before GPUI
        // starts, so the system theme resolves from it at launch, and a
        // later change arrives through the window's appearance observer.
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
            cx.new(|_| AndroidShell { root })
        });
        cx.spawn(async move |_| {
            opening
                .await
                .expect("failed to open the Android window");
        })
        .detach();

        restore_session.update(cx, |session, cx| session.restore(cx));
        cx.activate(true);
    });

    APPLICATION.with(|slot| {
        *slot.borrow_mut() = Some(handle);
    });
}

pub fn shutdown() {
    APPLICATION.with(|slot| {
        slot.borrow_mut().take();
    });
}
