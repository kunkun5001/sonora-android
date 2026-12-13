//! The Android backend: a `WebView` in its own Activity (shown) or offscreen (scripted),
//! driven through the Kotlin bridge in `gpui_android`.
//!
//! This crate cannot depend on the platform crate, so `gpui_android` registers the bridge
//! calls here at startup, the same way `music` takes its browser opener. Until it does,
//! `supported()` is false and sign-in falls back to pasting a cookie header by hand.
//!
//! Android's `CookieManager` is one store for the whole app, not a throwaway store per
//! window like the desktop backends have. A sign-in window therefore clears it first, so a
//! stale session cannot be mistaken for the one the user is about to make, and the proof
//! cookies are read back as the `Cookie` header `CookieManager` itself would send.

use std::sync::OnceLock;

use anyhow::{Result, bail};

use crate::{Cookie, Target};

/// The bridge calls `gpui_android` registers. `open` also receives the style script for the
/// target, already wrapped by [`crate::styling`], so the Kotlin side only evaluates it.
pub struct AndroidBackend {
    pub open: fn(&Target, Option<&str>) -> bool,
    pub closed: fn() -> bool,
    pub host: fn() -> Option<String>,
    /// The `Cookie` header the store would send to `url`, when it holds any.
    pub cookies: fn(&str) -> Option<String>,
    pub load: fn(&str),
    pub run: fn(&str),
    pub close: fn(),
}

static BACKEND: OnceLock<AndroidBackend> = OnceLock::new();

/// Registers the Android WebView bridge. Called once at startup by `gpui_android`.
pub fn set_android_backend(backend: AndroidBackend) {
    let _ = BACKEND.set(backend);
}

pub(crate) fn supported() -> bool {
    BACKEND.get().is_some()
}

pub(crate) struct Window {
    /// Where cookies are read from, as a URL `CookieManager` can scope to.
    landing: String,
    domain: String,
    sign_in: bool,
    proof: Vec<String>,
}

impl Window {
    pub(crate) fn open(target: &Target) -> Result<Self> {
        let Some(backend) = BACKEND.get() else {
            bail!("no Android WebView bridge is registered");
        };
        let style = crate::styling(target);
        if !(backend.open)(target, style.as_deref()) {
            bail!("the Android WebView window could not be opened");
        }
        Ok(Self {
            landing: landing_url(&target.landing),
            domain: target.domain.clone(),
            sign_in: target.sign_in,
            proof: target.proof.clone(),
        })
    }

    pub(crate) fn closed(&self) -> bool {
        BACKEND.get().is_none_or(|backend| (backend.closed)())
    }

    pub(crate) fn host(&self) -> Option<String> {
        BACKEND.get().and_then(|backend| (backend.host)())
    }

    pub(crate) fn fetch(&mut self) -> Option<Vec<Cookie>> {
        let header = (BACKEND.get()?.cookies)(&self.landing)?;
        // Until a proof cookie lands, an unproven header is no answer at all:
        // reading it as a signed-out landing would reload the sign-in page
        // mid-flow. Once proven, `poll` captures and closes automatically —
        // account/channel choice happens in Sonora, not in this window.
        if self.sign_in && !crate::proven(&header, &self.proof) {
            return None;
        }
        Some(
            header
                .split(';')
                .filter_map(|pair| pair.trim().split_once('='))
                .map(|(name, value)| Cookie {
                    name: name.trim().to_string(),
                    value: value.trim().to_string(),
                    // CookieManager already scoped these to the landing host, so every one
                    // of them belongs to the target domain or a subdomain of it.
                    domain: self.domain.clone(),
                })
                .collect(),
        )
    }

    pub(crate) fn load(&self, url: &str) {
        if let Some(backend) = BACKEND.get() {
            (backend.load)(url);
        }
    }

    pub(crate) fn run(&self, script: &str) {
        if let Some(backend) = BACKEND.get() {
            (backend.run)(script);
        }
    }

    pub(crate) fn close(&self) {
        if let Some(backend) = BACKEND.get() {
            (backend.close)();
        }
    }
}

/// A landing is a bare host for sign-ins (`music.youtube.com`) and a full URL for pages a
/// provider finishes on; `CookieManager` wants the URL form either way.
fn landing_url(landing: &str) -> String {
    match landing.contains("://") {
        true => landing.to_string(),
        false => format!("https://{landing}/"),
    }
}
