use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Global, Hsla, ImageCacheError, ImageSource, ObjectFit, Pixels,
    RenderImage, Task, Window, div, img,
};
use state::{Outcome, Sonora, Toasts};
use ui::ActiveTheme as _;

use crate::root::Root;

/// The largest file read as a background image.
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// The folder under the data folder holding Sonora's own copy of the background image.
const KEPT_DIRECTORY: &str = "background";
/// The file name of that copy, before its extension. One name for every pick, so swapping the
/// image replaces the copy instead of leaving the old one behind.
const KEPT_NAME: &str = "wallpaper";

/// The image the listener laid behind the whole window. It is decoded once for the screen the
/// window is on and held here, apart from the artwork cache, whose budget a picture this size
/// would use up.
#[derive(Default)]
pub(crate) struct Wallpaper {
    /// The file `image` was read from, or the one being read now.
    path: Option<PathBuf>,
    image: Option<Arc<RenderImage>>,
    load: Option<Task<()>>,
}

/// An image the listener just picked in Settings, decoded there before the pick was saved, for
/// the root to take over in place of the one it holds. Handing it over spares a second decode
/// and replaces the held image even when the file has the same path.
struct Picked(Option<(PathBuf, Arc<RenderImage>)>);

impl Global for Picked {}

/// Decodes the file the listener picked for a window on `room`, before the pick is saved. The
/// caller saves it only once this succeeds and then hands the image over with `hand_over`.
pub(crate) fn decode_pick(
    path: PathBuf,
    room: (u32, u32),
    cx: &App,
) -> Task<Result<RenderImage, ImageCacheError>> {
    cx.background_spawn(async move { read(&path, room) })
}

/// Leaves a decoded pick for the root, which takes it on its next frame.
pub(crate) fn hand_over(path: PathBuf, image: RenderImage, cx: &mut App) {
    cx.set_global(Picked(Some((path, Arc::new(image)))));
}

/// Copies a picked image into Sonora's own data folder and answers with the copy's path, which
/// is what the settings keep. A file picker may hand over a temporary copy that vanishes on the
/// next restart, so the picked path itself is never stored. The copy lands beside the state
/// database and the vault key, and replaces any copy of the same extension in one rename, so a
/// failed copy leaves the current background's file as it was.
pub(crate) fn keep(path: &Path) -> io::Result<PathBuf> {
    let directory = kept_directory().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "no data folder for the background")
    })?;
    keep_in(&directory, path)
}

/// Deletes `path` when it is Sonora's own kept copy, and leaves every other file alone, so
/// removing or swapping the background never deletes the listener's original picture. A path
/// stored before copies were kept names some other file and is left as it is.
pub(crate) fn forget(path: &Path) {
    let Some(directory) = kept_directory() else {
        return;
    };
    forget_in(&directory, path);
}

/// The folder holding the kept copy, beside the state database in the data folder.
fn kept_directory() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("sonora").join(KEPT_DIRECTORY))
}

fn keep_in(directory: &Path, path: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let kept = directory.join(format!("{KEPT_NAME}.{}", extension(path)));
    if kept == path {
        return Ok(kept);
    }
    let staging = directory.join(format!("{KEPT_NAME}.tmp"));
    std::fs::copy(path, &staging)?;
    std::fs::rename(&staging, &kept)?;
    Ok(kept)
}

fn forget_in(directory: &Path, path: &Path) {
    let kept =
        path.parent() == Some(directory) && path.file_stem().is_some_and(|stem| stem == KEPT_NAME);
    if !kept {
        return;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(
            "wallpaper: cannot delete the kept background {}: {error}",
            path.display()
        ),
    }
}

/// The extension the kept copy takes from the pick, kept to plain letters and digits so a
/// strange file name cannot steer the copy's path. The decoder reads the bytes either way.
fn extension(path: &Path) -> String {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 8
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    extension.unwrap_or_else(|| "img".to_owned())
}

impl Wallpaper {
    /// Takes over an image just picked in Settings, or starts reading the image the settings
    /// name when it is not the one held, and lets go of the held one when they name another or
    /// none. Returns whether the settings name an image, which is what makes the window opaque
    /// to the desktop, whether or not the file decodes.
    pub(crate) fn follow(&mut self, window: &mut Window, cx: &mut Context<Root>) -> bool {
        let picked = cx
            .try_global::<Picked>()
            .is_some_and(|picked| picked.0.is_some())
            .then(|| cx.global_mut::<Picked>().0.take())
            .flatten();
        let wanted = Sonora::global(cx).settings.read(cx).background_image();
        if let Some((path, image)) = picked
            && wanted == Some(path.as_path())
        {
            self.load = None;
            if let Some(old) = self.image.replace(image) {
                cx.drop_image(old, Some(window));
            }
            self.path = Some(path);
            return true;
        }
        if wanted == self.path.as_deref() {
            return self.path.is_some();
        }
        self.path = wanted.map(Path::to_path_buf);
        self.load = None;
        if let Some(image) = self.image.take() {
            cx.drop_image(image, Some(window));
        }
        let Some(path) = self.path.clone() else {
            return false;
        };

        let room = room(window, cx);
        let decode = cx.background_spawn({
            let path = path.clone();
            async move { read(&path, room) }
        });
        self.load = Some(cx.spawn(async move |root, cx| {
            let decoded = decode.await;
            root.update(cx, |root, cx| {
                if root.wallpaper.path.as_deref() != Some(path.as_path()) {
                    return;
                }
                match decoded {
                    Ok(image) => root.wallpaper.image = Some(Arc::new(image)),
                    Err(error) => {
                        log::warn!("wallpaper: cannot show {}: {error}", path.display());
                        Toasts::show(Outcome::Failed, "toast-background-image-failed", cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        true
    }

    /// The layer under everything else the window draws. The page colour goes down at full
    /// strength, since nothing of the desktop shows through, then the image once it is decoded,
    /// then `veil`, the see-through page colour the root would otherwise have painted itself.
    /// `radius` rounds the layer where the window's corners are the app's to draw.
    pub(crate) fn layer(&self, radius: Option<Pixels>, veil: Option<Hsla>, cx: &App) -> AnyElement {
        let ground = Hsla {
            a: 1.,
            ..cx.theme().background
        };
        let rounded = |this: gpui::Div| match radius {
            Some(radius) => this.rounded(radius),
            None => this,
        };

        rounded(div().absolute().inset_0().bg(ground))
            .when_some(self.image.clone(), |this, image| {
                this.child(
                    img(ImageSource::Render(image))
                        .id("wallpaper")
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .when_some(radius, |this, radius| this.rounded(radius)),
                )
            })
            .when_some(veil, |this, veil| {
                this.child(rounded(div().absolute().inset_0().bg(veil)))
            })
            .into_any_element()
    }
}

/// The size in device pixels of the screen the window is on, which is the most a background is
/// ever drawn at. A window that cannot name its screen answers with its own size. The screen's
/// size is in its own scale, which the interface scale does not enlarge.
pub(crate) fn room(window: &Window, cx: &App) -> (u32, u32) {
    let (size, scale) = match window.display(cx) {
        Some(display) => (display.bounds().size, window.scale_factor() / window.zoom()),
        None => (window.viewport_size(), window.scale_factor()),
    };
    let device = |side: Pixels| (side.as_f32() * scale).ceil().max(1.) as u32;

    (device(size.width), device(size.height))
}

/// Reads the file at `path` and decodes it for a screen of `room` device pixels.
fn read(path: &Path, room: (u32, u32)) -> Result<RenderImage, ImageCacheError> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_FILE_BYTES {
        return Err(ImageCacheError::Asset(
            format!("the file is {size} bytes, more than a background may be").into(),
        ));
    }
    ui::wallpaper(&std::fs::read(path)?, room)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder of this test's own, emptied before and after.
    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("sonora-wallpaper-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn a_pick_is_copied_and_only_the_copy_is_forgotten() {
        let scratch = scratch("copy");
        let picked = scratch.join("holiday photo.PNG");
        std::fs::write(&picked, b"picture").unwrap();
        let kept_directory = scratch.join(KEPT_DIRECTORY);

        let kept = keep_in(&kept_directory, &picked).unwrap();
        assert_eq!(kept, kept_directory.join("wallpaper.png"));
        assert_eq!(std::fs::read(&kept).unwrap(), b"picture");

        // The listener's original is never the file removal deletes.
        forget_in(&kept_directory, &picked);
        assert!(picked.exists());

        forget_in(&kept_directory, &kept);
        assert!(!kept.exists());
        // Forgetting twice is quiet, since the file may already be gone.
        forget_in(&kept_directory, &kept);

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_swap_replaces_the_copy_and_a_strange_extension_is_tamed() {
        let scratch = scratch("swap");
        let kept_directory = scratch.join(KEPT_DIRECTORY);
        let first = scratch.join("first.jpg");
        std::fs::write(&first, b"first").unwrap();
        let kept = keep_in(&kept_directory, &first).unwrap();

        let second = scratch.join("second.jpg");
        std::fs::write(&second, b"second").unwrap();
        let swapped = keep_in(&kept_directory, &second).unwrap();
        assert_eq!(swapped, kept);
        assert_eq!(std::fs::read(&swapped).unwrap(), b"second");
        assert!(!kept_directory.join("wallpaper.tmp").exists());

        let strange = scratch.join("third.verylongextension");
        std::fs::write(&strange, b"third").unwrap();
        let tamed = keep_in(&kept_directory, &strange).unwrap();
        assert_eq!(tamed, kept_directory.join("wallpaper.img"));

        let _ = std::fs::remove_dir_all(&scratch);
    }
}
