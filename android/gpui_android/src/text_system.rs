//! `impl PlatformTextSystem` for Android.
//!
//! Desktop GPUI gets fonts from font-kit (fontconfig/CoreText). Android has neither, but it
//! does ship a complete font stack under `/system/fonts`. The fork already contains a
//! platform-neutral cosmic-text + swash implementation (`gpui_renderer_wgpu::CosmicTextSystem`), so
//! this type only has to populate it with the platform's fonts and select the fallback family.
//!
//! Fonts are loaded once, at platform construction, because the rasterizer queries metrics
//! per glyph run per frame. `/system/fonts` is read natively; there is no fontconfig and no
//! JNI round-trip on the frame path.

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{
    Bounds, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId, LineLayout,
    MissingGlyphSink, Pixels, PlatformTextSystem, RenderGlyphParams, Result, Size,
    TextRenderingMode,
};
use gpui_renderer_wgpu::CosmicTextSystem;

/// Fonts the Android platform guarantees. The file names are stable across AOSP releases;
/// newer releases add files, they do not remove these. Missing files are skipped so a
/// customized OEM image still starts with whatever it does provide.
const SYSTEM_FONTS: &[&str] = &[
    "/system/fonts/Roboto-Regular.ttf",
    "/system/fonts/Roboto-Italic.ttf",
    "/system/fonts/Roboto-Medium.ttf",
    "/system/fonts/Roboto-MediumItalic.ttf",
    "/system/fonts/Roboto-Bold.ttf",
    "/system/fonts/Roboto-BoldItalic.ttf",
    "/system/fonts/Roboto-Light.ttf",
    "/system/fonts/Roboto-Thin.ttf",
    "/system/fonts/RobotoCondensed-Regular.ttf",
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSansCJK-Bold.ttc",
    "/product/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoColorEmoji.ttf",
];

pub struct AndroidTextSystem {
    inner: CosmicTextSystem,
}

impl AndroidTextSystem {
    pub fn new() -> Self {
        let inner = CosmicTextSystem::new_without_system_fonts("Roboto");

        let mut loaded = Vec::new();
        for path in SYSTEM_FONTS {
            match std::fs::read(path) {
                Ok(bytes) => loaded.push(Cow::Owned(bytes)),
                Err(error) => {
                    log::warn!("could not read system font {path}: {error}");
                }
            }
        }

        for dir in ["/system/fonts", "/product/fonts"] {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let file_name = entry.file_name().to_string_lossy().into_owned();
                    let name = file_name.to_lowercase();
                    if (name.contains("cjk") || name.contains("notosansjp"))
                        && !SYSTEM_FONTS.iter().any(|p| p.ends_with(&file_name))
                    {
                        if let Ok(bytes) = std::fs::read(entry.path()) {
                            log::info!("loading extra CJK font {:?}", entry.path());
                            loaded.push(Cow::Owned(bytes));
                        }
                    }
                }
            }
        }

        if loaded.is_empty() {
            log::error!("no Android system fonts could be loaded; text will not render");
        } else if let Err(error) = inner.add_fonts(loaded) {
            log::error!("failed to register Android system fonts: {error:#}");
        }

        Self { inner }
    }
}

impl PlatformTextSystem for AndroidTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.inner.add_fonts(fonts)
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.inner.set_missing_glyph_sink(sink);
    }

    fn all_font_names(&self) -> Vec<String> {
        self.inner.all_font_names()
    }

    fn font_id(&self, descriptor: &Font) -> Result<FontId> {
        self.inner.font_id(descriptor)
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.inner.prewarm_fonts(font_ids);
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.inner.font_metrics(font_id)
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        self.inner.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.inner.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.inner.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.inner.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.inner.rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.inner.layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        // Subpixel AA is meaningless on a rotated phone display.
        TextRenderingMode::Grayscale
    }
}
