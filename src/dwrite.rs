#[cfg(windows)]
use std::collections::HashMap;
#[cfg(windows)]
use std::mem::ManuallyDrop;

#[cfg(windows)]
use windows::Win32::Graphics::DirectWrite::*;
#[cfg(windows)]
use windows::core::{Interface, PCWSTR};

/// A rasterized glyph. `left`/`top` are relative to the pen position on the baseline (top < 0 above it).
pub struct Bitmap {
    pub left: i32,
    pub top: i32,
    pub w: u32,
    pub h: u32,
    /// RGBA: one coverage per subpixel in rgb (equal for grayscale), alpha = max.
    pub rgba: Vec<u8>,
}

/// Glyph rasterizer on DirectWrite, the engine of Windows Terminal: hinting, ClearType filtering
/// and the system text settings come from Windows itself.
#[cfg(windows)]
pub struct DWrite {
    factory: IDWriteFactory2,
    collection: IDWriteFontCollection,
    faces: HashMap<(String, u8), Option<IDWriteFontFace>>,
    pub gamma: f32,
    pub contrast: f32,
    pub gray_contrast: f32,
}

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

#[cfg(windows)]
impl DWrite {
    pub fn new() -> Option<Self> {
        unsafe {
            let factory: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let mut collection = None;
            factory.GetSystemFontCollection(&mut collection, false).ok()?;
            let params = factory.CreateRenderingParams().ok()?;
            let contrast = params.GetEnhancedContrast();
            let gray_contrast = params
                .cast::<IDWriteRenderingParams1>()
                .map_or(contrast, |p| p.GetGrayscaleEnhancedContrast());
            Some(Self {
                factory,
                collection: collection?,
                faces: HashMap::new(),
                gamma: params.GetGamma(),
                contrast,
                gray_contrast,
            })
        }
    }

    fn face(&mut self, family: &str, style: u8) -> Option<IDWriteFontFace> {
        if let Some(face) = self.faces.get(&(family.to_string(), style)) {
            return face.clone();
        }
        let face = unsafe {
            let name: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
            let mut index = 0u32;
            let mut exists = windows::core::BOOL(0);
            let found = self
                .collection
                .FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut exists)
                .is_ok()
                && exists.as_bool();
            found
                .then(|| {
                    let weight = if style & BOLD != 0 {
                        DWRITE_FONT_WEIGHT_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    };
                    let slant = if style & ITALIC != 0 {
                        DWRITE_FONT_STYLE_ITALIC
                    } else {
                        DWRITE_FONT_STYLE_NORMAL
                    };
                    let font = self
                        .collection
                        .GetFontFamily(index)
                        .ok()?
                        .GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, slant)
                        .ok()?;
                    font.CreateFontFace().ok()
                })
                .flatten()
        };
        self.faces.insert((family.to_string(), style), face.clone());
        face
    }

    /// First family of `families` that has the character. None if none has it, or for blank glyphs.
    pub fn glyph(&mut self, families: &[&str], c: char, style: u8, px: f32, cleartype: bool) -> Option<Bitmap> {
        for family in families {
            let Some(face) = self.face(family, style) else { continue };
            let mut index = 0u16;
            if unsafe { face.GetGlyphIndices(&(c as u32), 1, &mut index) }.is_err() || index == 0 {
                continue;
            }
            return self.render(&face, index, px, cleartype);
        }
        None
    }

    fn render(&self, face: &IDWriteFontFace, index: u16, px: f32, cleartype: bool) -> Option<Bitmap> {
        unsafe {
            let run = DWRITE_GLYPH_RUN {
                fontFace: ManuallyDrop::new(Some(face.clone())),
                fontEmSize: px,
                glyphCount: 1,
                glyphIndices: &index,
                glyphAdvances: std::ptr::null(),
                glyphOffsets: std::ptr::null(),
                isSideways: false.into(),
                bidiLevel: 0,
            };
            let mode = if cleartype {
                DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE
            } else {
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE
            };
            let analysis = self.factory.CreateGlyphRunAnalysis(
                &run,
                None,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                DWRITE_MEASURING_MODE_NATURAL,
                DWRITE_GRID_FIT_MODE_ENABLED,
                mode,
                0.0,
                0.0,
            );
            // Release the face reference the run holds.
            drop(ManuallyDrop::into_inner(run.fontFace));
            let analysis = analysis.ok()?;
            let texture = if cleartype {
                DWRITE_TEXTURE_CLEARTYPE_3x1
            } else {
                DWRITE_TEXTURE_ALIASED_1x1
            };
            let b = analysis.GetAlphaTextureBounds(texture).ok()?;
            let (w, h) = ((b.right - b.left).max(0) as u32, (b.bottom - b.top).max(0) as u32);
            if w == 0 || h == 0 {
                return None;
            }
            let bpp = if cleartype { 3 } else { 1 };
            let mut data = vec![0u8; (w * h) as usize * bpp];
            analysis.CreateAlphaTexture(texture, &b, &mut data).ok()?;
            let rgba = if cleartype {
                data.chunks(3).flat_map(|p| [p[0], p[1], p[2], p[0].max(p[1]).max(p[2])]).collect()
            } else {
                data.iter().flat_map(|a| [*a, *a, *a, *a]).collect()
            };
            Some(Bitmap {
                left: b.left,
                top: b.top,
                w,
                h,
                rgba,
            })
        }
    }
}

/// No DirectWrite: `new` gives None and the cosmic-text path rasterizes every glyph.
#[cfg(not(windows))]
pub struct DWrite {
    pub gamma: f32,
    pub contrast: f32,
    pub gray_contrast: f32,
}

#[cfg(not(windows))]
impl DWrite {
    pub fn new() -> Option<Self> {
        None
    }

    pub fn glyph(&mut self, _families: &[&str], _c: char, _style: u8, _px: f32, _cleartype: bool) -> Option<Bitmap> {
        None
    }
}

/// Alpha correction coefficients for a text gamma, as Direct2D uses them (gamma 1.0 to 2.2).
pub fn gamma_ratios(gamma: f32) -> [f32; 4] {
    const RATIOS: [[f32; 4]; 13] = [
        [0.0000, 0.0000, 0.0000, 0.0000],
        [0.0166, -0.0807, 0.2227, -0.0751],
        [0.0350, -0.1760, 0.4325, -0.1370],
        [0.0543, -0.2821, 0.6302, -0.1876],
        [0.0739, -0.3963, 0.8167, -0.2287],
        [0.0933, -0.5161, 0.9926, -0.2616],
        [0.1121, -0.6395, 1.1588, -0.2877],
        [0.1300, -0.7649, 1.3159, -0.3080],
        [0.1469, -0.8911, 1.4644, -0.3234],
        [0.1627, -1.0170, 1.6051, -0.3347],
        [0.1773, -1.1420, 1.7385, -0.3426],
        [0.1908, -1.2652, 1.8650, -0.3476],
        [0.2031, -1.3864, 1.9851, -0.3501],
    ];
    let i = (((gamma - 1.0) * 10.0).round() as i32).clamp(0, 12) as usize;
    RATIOS[i].map(|r| r / 4.0)
}
