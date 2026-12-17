//! The iOS backend: a `WKWebView` over a non-persistent data store, presented
//! as a modal sheet the user can swipe away, or tucked invisibly into the key
//! window when the page only runs its script. UIKit and WebKit are
//! main-thread only, and so is every call here; WebKit runs the cookie
//! completion on the main thread too, which is what lets `Fetch` sit in an
//! `Rc`.
//!
//! WebKit and UIKit are reached through raw messages rather than their
//! binding crates: the workspace's `objc2-web-kit` is built with AppKit
//! features and there is no `objc2-ui-kit` in this workspace, so the handful
//! of classes used here are looked up by name instead.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use anyhow::{Context as _, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_foundation::{NSArray, NSHTTPCookie, NSRect, NSString, NSURL, NSURLRequest};

use crate::native::{Fetch, Reading};
use crate::{Cookie, Target};

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

/// Safari's own user agent. WebKit's default leaves out the `Version/…
/// Safari/…` tail, and Google refuses to sign in a browser it reads as
/// embedded.
const USER_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) \
    AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";

pub(crate) fn supported() -> bool {
    true
}

/// Looks a class up by name; every class here ships with the OS.
fn class(name: &std::ffi::CStr) -> Result<&'static AnyClass> {
    AnyClass::get(name).with_context(|| format!("the {name:?} class is missing"))
}

/// Whether `object` answers to `selector`, so a setter the running OS has
/// dropped is skipped instead of crashing the sign-in.
fn responds_to(object: *mut AnyObject, selector: objc2::runtime::Sel) -> bool {
    // SAFETY: `respondsToSelector:` is an `NSObject` method every object here
    // inherits, and the caller holds the object on the main thread.
    unsafe { msg_send![object, respondsToSelector: selector] }
}

/// Retains an autoreleased object a message handed back.
fn retained(object: *mut AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: the pointer came from an Objective-C message on this thread.
    unsafe { Retained::retain(object) }
}

pub(crate) struct Window {
    view: Retained<AnyObject>,
    /// The sheet's view controller when shown; `None` for a scripted page
    /// living invisibly in the key window.
    controller: Option<Retained<AnyObject>>,
    cookies: Retained<AnyObject>,
    fetch: Rc<RefCell<Fetch>>,
    /// Whether `close` has been called. This is what `closed` answers for a
    /// hidden window, and it keeps a sheet the app dismissed itself from
    /// reading as one the user swiped away mid-poll.
    dismissed: Rc<RefCell<bool>>,
}

impl Window {
    pub(crate) fn open(target: &Target) -> Result<Self> {
        MainThreadMarker::new().context("the sign-in window has to open on the main thread")?;
        let url = NSURL::URLWithString(&NSString::from_str(&target.url))
            .context("cannot parse the sign-in url")?;
        let key_window = key_window().context("there is no key window to present from")?;
        // SAFETY: `bounds` is a plain `CGRect` property of every view.
        let frame: NSRect = unsafe { msg_send![&*key_window, bounds] };

        // The view copies the configuration, so the store is read back off
        // the view afterwards.
        let configuration = unsafe {
            let configuration: *mut AnyObject = msg_send![class(c"WKWebViewConfiguration")?, new];
            let store: *mut AnyObject =
                msg_send![class(c"WKWebsiteDataStore")?, nonPersistentDataStore];
            let _: () = msg_send![configuration, setWebsiteDataStore: store];
            // Inline playback keeps media pages from seizing the screen, and
            // no media type needs a user action before it plays, matching
            // the other backends. Both live on the configuration, so they
            // are set before the view copies it. The pre-iOS-10 spelling of
            // the second (`WKPreferences`
            // `setMediaPlaybackRequiresUserAction:`) no longer exists and
            // messaging it crashes, so each setter is sent only where the
            // object answers to it.
            if responds_to(configuration, objc2::sel!(setAllowsInlineMediaPlayback:)) {
                let _: () = msg_send![configuration, setAllowsInlineMediaPlayback: true];
            }
            if responds_to(
                configuration,
                objc2::sel!(setMediaTypesRequiringUserActionForPlayback:),
            ) {
                // `WKAudiovisualMediaTypesNone`.
                let _: () =
                    msg_send![configuration, setMediaTypesRequiringUserActionForPlayback: 0usize];
            }
            retained(configuration).context("cannot create the web view configuration")?
        };
        let view = unsafe {
            let allocated: *mut AnyObject = msg_send![class(c"WKWebView")?, alloc];
            let view: *mut AnyObject = msg_send![
                allocated,
                initWithFrame: frame,
                configuration: &*configuration
            ];
            // `alloc`/`init` hand back a +1 reference.
            Retained::from_raw(view).context("cannot create the web view")?
        };
        let agent = target.agent.as_deref().unwrap_or(USER_AGENT);
        unsafe {
            let _: () = msg_send![&*view, setCustomUserAgent: &*NSString::from_str(agent)];
        }
        let styling = crate::styling(target);
        for source in target.script.iter().chain(&styling) {
            // The view copied the configuration, so the script goes into the
            // copy it kept. Injection time 0 is document start.
            unsafe {
                let allocated: *mut AnyObject = msg_send![class(c"WKUserScript")?, alloc];
                let script: *mut AnyObject = msg_send![
                    allocated,
                    initWithSource: &*NSString::from_str(source),
                    injectionTime: 0isize,
                    forMainFrameOnly: true
                ];
                let script = Retained::from_raw(script).context("cannot create the user script")?;
                let kept: *mut AnyObject = msg_send![&*view, configuration];
                let controller: *mut AnyObject = msg_send![kept, userContentController];
                let _: () = msg_send![controller, addUserScript: &*script];
            }
        }
        let cookies = unsafe {
            let kept: *mut AnyObject = msg_send![&*view, configuration];
            let store: *mut AnyObject = msg_send![kept, websiteDataStore];
            let cookies: *mut AnyObject = msg_send![store, httpCookieStore];
            retained(cookies).context("the web view has no cookie store")?
        };

        let controller = if target.shown {
            let controller = unsafe {
                let controller: *mut AnyObject = msg_send![class(c"UIViewController")?, new];
                let controller =
                    retained(controller).context("cannot create the sheet controller")?;
                let _: () = msg_send![&*controller, setView: &*view];
                controller
            };
            let presenter =
                presenter(&key_window).context("there is no view controller to present from")?;
            unsafe {
                let _: () = msg_send![
                    &*presenter,
                    presentViewController: &*controller,
                    animated: true,
                    completion: std::ptr::null_mut::<AnyObject>()
                ];
            }
            Some(controller)
        } else {
            // A background page is never looked at, but WebKit only drives a
            // view inside a window, so it rides along invisibly.
            unsafe {
                let _: () = msg_send![&*view, setAlpha: 0.01f64];
                let _: () = msg_send![&*view, setUserInteractionEnabled: false];
                let _: () = msg_send![&*key_window, addSubview: &*view];
            }
            None
        };
        unsafe {
            let request = NSURLRequest::requestWithURL(&url);
            let _: *mut AnyObject = msg_send![&*view, loadRequest: &*request];
        }

        Ok(Self {
            view,
            controller,
            cookies,
            fetch: Rc::new(RefCell::new(Fetch::Idle)),
            dismissed: Rc::new(RefCell::new(false)),
        })
    }

    /// True once the window is gone: a sheet the user swiped away has no
    /// presenting controller left, and a hidden page is gone only when the
    /// app closes it.
    pub(crate) fn closed(&self) -> bool {
        if *self.dismissed.borrow() {
            return true;
        }
        match &self.controller {
            Some(controller) => unsafe {
                let presenting: *mut AnyObject = msg_send![&**controller, presentingViewController];
                presenting.is_null()
            },
            None => false,
        }
    }

    pub(crate) fn host(&self) -> Option<String> {
        let url: *mut AnyObject = unsafe { msg_send![&*self.view, URL] };
        let url = retained(url)?;
        // SAFETY: the view's `URL` is an `NSURL`.
        let url = unsafe { &*(&*url as *const AnyObject).cast::<NSURL>() };
        url.host().map(|host| host.to_string())
    }

    /// Hands back a finished cookie fetch, or starts one when none is in
    /// flight.
    pub(crate) fn fetch(&mut self) -> Option<Vec<Cookie>> {
        let reading = self.fetch.borrow_mut().take();
        match reading {
            Reading::Done(cookies) => return Some(cookies),
            Reading::Waiting => return None,
            Reading::Start => {}
        }
        let slot = self.fetch.clone();
        let done = RcBlock::new(move |found: NonNull<NSArray<NSHTTPCookie>>| {
            // SAFETY: WebKit hands the completion its cookie array.
            let found = unsafe { found.as_ref() };
            let cookies = found
                .iter()
                .map(|cookie| Cookie {
                    name: cookie.name().to_string(),
                    value: cookie.value().to_string(),
                    domain: cookie.domain().to_string(),
                })
                .collect();
            *slot.borrow_mut() = Fetch::Done(cookies);
        });
        unsafe {
            let _: () = msg_send![&*self.cookies, getAllCookies: &*done];
        }
        None
    }

    /// Navigates the view to `url`; a url that does not parse is ignored.
    pub(crate) fn load(&self, url: &str) {
        let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
            return;
        };
        unsafe {
            let request = NSURLRequest::requestWithURL(&url);
            let _: *mut AnyObject = msg_send![&*self.view, loadRequest: &*request];
        }
    }

    /// Evaluates `script` in the page world, where the user script runs too.
    pub(crate) fn run(&self, script: &str) {
        unsafe {
            let _: () = msg_send![
                &*self.view,
                evaluateJavaScript: &*NSString::from_str(script),
                completionHandler: std::ptr::null_mut::<AnyObject>()
            ];
        }
    }

    pub(crate) fn close(&self) {
        if !self.closed() {
            unsafe {
                match &self.controller {
                    Some(controller) => {
                        let _: () = msg_send![
                            &**controller,
                            dismissViewControllerAnimated: true,
                            completion: std::ptr::null_mut::<AnyObject>()
                        ];
                    }
                    None => {
                        let _: () = msg_send![&*self.view, removeFromSuperview];
                    }
                }
            }
        }
        *self.dismissed.borrow_mut() = true;
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.close();
    }
}

/// The app's key window, through the connected scene rather than the
/// deprecated `keyWindow` shortcut.
fn key_window() -> Option<Retained<AnyObject>> {
    unsafe {
        let application: *mut AnyObject =
            msg_send![class(c"UIApplication").ok()?, sharedApplication];
        let scenes: *mut AnyObject = msg_send![application, connectedScenes];
        let scene: *mut AnyObject = msg_send![scenes, anyObject];
        if scene.is_null() {
            return None;
        }
        let windows: *mut AnyObject = msg_send![scene, windows];
        let window: *mut AnyObject = msg_send![windows, firstObject];
        retained(window)
    }
}

/// The topmost view controller of the key window, so the sheet presents over
/// whatever is already up.
fn presenter(key_window: &AnyObject) -> Option<Retained<AnyObject>> {
    unsafe {
        let mut controller: *mut AnyObject = msg_send![key_window, rootViewController];
        loop {
            if controller.is_null() {
                return None;
            }
            let presented: *mut AnyObject = msg_send![controller, presentedViewController];
            if presented.is_null() {
                return retained(controller);
            }
            controller = presented;
        }
    }
}
