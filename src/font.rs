use std::collections::HashMap;
use std::path::PathBuf;

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight, fontdb};

pub const ATLAS_SIZE: u32 = 2048;

// Loading only these files keeps startup fast. A full system scan costs hundreds of ms.
#[cfg(windows)]
const FONT_FILES: &[&str] = &[
    "CascadiaMono.ttf",
    "consola.ttf",
    "consolab.ttf",
    "consolai.ttf",
    "consolaz.ttf",
    "seguisym.ttf",
    "seguiemj.ttf",
    "segoeui.ttf",
    "msgothic.ttc",
    "malgun.ttf",
];
#[cfg(not(windows))]
const FONT_FILES: &[&str] = &[
    "Menlo.ttc",
    "SFNSMono.ttf",
    "SFNSMonoItalic.ttf",
    "Apple Symbols.ttf",
    "Apple Color Emoji.ttc",
    "AppleSDGothicNeo.ttc",
    "Hiragino Sans GB.ttc",
    "SFNS.ttf",
];

/// Terminal families in order of preference, when the settings name none or a missing one.
#[cfg(windows)]
const DEFAULT_FAMILIES: &[&str] = &["Cascadia Mono", "Consolas"];
#[cfg(not(windows))]
const DEFAULT_FAMILIES: &[&str] = &["SF Mono", "Menlo"];

/// Monochrome symbols (✳, ⏺) that the terminal font lacks.
#[cfg(windows)]
const SYMBOL_FAMILY: &str = "Segoe UI Symbol";
#[cfg(not(windows))]
const SYMBOL_FAMILY: &str = "Apple Symbols";

#[cfg(windows)]
fn font_dirs() -> Vec<PathBuf> {
    let system = std::env::var("WINDIR").map_or(PathBuf::from("C:\\Windows\\Fonts"), |w| PathBuf::from(w).join("Fonts"));
    let user = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Microsoft").join("Windows").join("Fonts"));
    std::iter::once(system).chain(user).collect()
}

#[cfg(not(windows))]
fn font_dirs() -> Vec<PathBuf> {
    let user = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library").join("Fonts"));
    ["/System/Library/Fonts", "/Library/Fonts"].into_iter().map(PathBuf::from).chain(user).collect()
}

/// Loads only the font files whose name contains the family name (spaces removed).
fn load_matching(db: &mut fontdb::Database, family: &str, dirs: &[PathBuf]) {
    let key: String = family.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase().replace([' ', '-', '_'], "");
            let Some(stem) = name
                .strip_suffix(".ttf")
                .or_else(|| name.strip_suffix(".otf"))
                .or_else(|| name.strip_suffix(".ttc"))
            else {
                continue;
            };
            // Only the four styles the renderer uses; each extra file costs startup time.
            let Some(rest) = stem.find(&key).map(|i| &stem[i + key.len()..]) else {
                continue;
            };
            if matches!(rest, "" | "regular" | "bold" | "italic" | "bolditalic") || rest.starts_with('[') {
                let _ = db.load_font_file(entry.path());
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct Glyph {
    pub atlas: [f32; 4],
    pub left: f32,
    pub top: f32,
    pub color: bool,
}

pub struct Upload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

struct Packer {
    x: u32,
    y: u32,
    row_h: u32,
}

pub struct GlyphCache {
    font_system: FontSystem,
    swash: SwashCache,
    buffer: Buffer,
    /// Second shaping buffer for STYLE_SMALL labels.
    small_buffer: Buffer,
    family: String,
    glyphs: HashMap<(char, u8), Option<Glyph>>,
    packer: Packer,
    pub uploads: Vec<Upload>,
    pub atlas_reset: bool,
    /// DirectWrite rasterizer; the cosmic-text path stays for color emoji.
    dwrite: Option<crate::dwrite::DWrite>,
    /// ClearType coverage (needs dual-source blending); grayscale otherwise.
    cleartype: bool,
    font_px: f32,
    small_px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    baseline: f32,
    pub small_w: f32,
    /// Middle of the lowercase letters, from the top of the cell.
    pub text_mid: f32,
    /// Offset that centers a small glyph on a normal text line.
    small_top: f32,
}

pub const STYLE_BOLD: u8 = 1;
pub const STYLE_ITALIC: u8 = 2;
/// UI labels: about 80 % of the terminal size, rasterized at that size (not scaled).
pub const STYLE_SMALL: u8 = 4;

impl GlyphCache {
    pub fn new(font_px: f32, wanted: Option<&str>) -> Self {
        let mut db = fontdb::Database::new();
        let dirs = font_dirs();
        for file in FONT_FILES {
            if let Some(path) = dirs.iter().map(|d| d.join(file)).find(|p| p.is_file()) {
                let _ = db.load_font_file(path);
            }
        }
        if let Some(name) = wanted {
            load_matching(&mut db, name, &dirs);
        }
        let has = |db: &fontdb::Database, f: &str| db.faces().any(|face| face.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(f)));
        // No known file had a terminal font: pay for the full scan rather than draw nothing.
        if !DEFAULT_FAMILIES.iter().any(|f| has(&db, f)) {
            db.load_system_fonts();
        }
        let family = wanted
            .filter(|w| has(&db, w))
            .or_else(|| DEFAULT_FAMILIES.iter().copied().find(|f| has(&db, f)))
            .unwrap_or(DEFAULT_FAMILIES[DEFAULT_FAMILIES.len() - 1]);
        // Use the family spelling stored in the font file.
        let family = db
            .faces()
            .flat_map(|face| face.families.iter())
            .find(|(n, _)| n.eq_ignore_ascii_case(family))
            .map_or(family.to_string(), |(n, _)| n.clone());

        let mut font_system = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let buffer = Buffer::new(&mut font_system, Metrics::new(font_px, font_px));
        let small_buffer = Buffer::new(&mut font_system, Metrics::new(font_px, font_px));
        let mut cache = Self {
            font_system,
            swash: SwashCache::new(),
            buffer,
            small_buffer,
            family,
            glyphs: HashMap::new(),
            packer: Packer { x: 1, y: 1, row_h: 0 },
            uploads: Vec::new(),
            atlas_reset: false,
            dwrite: crate::dwrite::DWrite::new(),
            cleartype: false,
            font_px,
            small_px: font_px,
            cell_w: 0.0,
            cell_h: 0.0,
            baseline: 0.0,
            text_mid: 0.0,
            small_w: 0.0,
            small_top: 0.0,
        };
        cache.set_size(font_px);
        cache
    }

    pub fn set_size(&mut self, font_px: f32) {
        let line_h = (font_px * 1.32).round();
        self.buffer.set_metrics(Metrics::new(font_px, line_h));
        self.buffer.set_size(Some(4096.0), Some(line_h * 2.0));
        self.shape("M", 0);
        let run = self.buffer.layout_runs().next();
        let (adv, baseline) = run
            .map(|r| (r.glyphs.first().map_or(font_px * 0.6, |g| g.w), r.line_y))
            .unwrap_or((font_px * 0.6, font_px));
        self.cell_w = adv.round().max(1.0);
        self.cell_h = line_h;
        self.baseline = baseline.round();
        self.text_mid = (baseline - 0.27 * font_px).round();

        let small_px = (font_px * 0.8).round();
        self.font_px = font_px;
        self.small_px = small_px;
        let small_line = (small_px * 1.32).round();
        self.small_buffer.set_metrics(Metrics::new(small_px, small_line));
        self.small_buffer.set_size(Some(4096.0), Some(small_line * 2.0));
        self.shape("M", STYLE_SMALL);
        let run = self.small_buffer.layout_runs().next();
        let (adv, baseline) = run
            .map(|r| (r.glyphs.first().map_or(small_px * 0.6, |g| g.w), r.line_y))
            .unwrap_or((small_px * 0.6, small_px));
        self.small_w = adv.round().max(1.0);
        self.small_top = ((line_h - small_line) * 0.5).round() + baseline.round();
        self.clear();
    }

    pub fn set_cleartype(&mut self, on: bool) {
        if self.cleartype != on {
            self.cleartype = on;
            self.clear();
        }
    }

    /// System text settings for the shader: gamma correction ratios and contrast boost.
    pub fn text_params(&self) -> ([f32; 4], f32) {
        match &self.dwrite {
            Some(d) => (
                crate::dwrite::gamma_ratios(d.gamma),
                if self.cleartype { d.contrast } else { d.gray_contrast },
            ),
            None => (crate::dwrite::gamma_ratios(1.8), 1.0),
        }
    }

    fn clear(&mut self) {
        self.glyphs.clear();
        self.uploads.clear();
        self.packer = Packer { x: 1, y: 1, row_h: 0 };
        self.atlas_reset = true;
    }

    fn shape(&mut self, text: &str, style: u8) {
        let family = self.family.clone();
        self.shape_with(text, style, &family);
    }

    fn shape_with(&mut self, text: &str, style: u8, family: &str) {
        let weight = if style & STYLE_BOLD != 0 { Weight::BOLD } else { Weight::NORMAL };
        let slant = if style & STYLE_ITALIC != 0 { Style::Italic } else { Style::Normal };
        let attrs = Attrs::new().family(Family::Name(family)).weight(weight).style(slant);
        let buffer = if style & STYLE_SMALL != 0 {
            &mut self.small_buffer
        } else {
            &mut self.buffer
        };
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
    }

    /// Horizontal advance of one cell in the given style.
    pub fn advance(&self, style: u8) -> f32 {
        if style & STYLE_SMALL != 0 { self.small_w } else { self.cell_w }
    }

    pub fn get(&mut self, c: char, style: u8) -> Option<Glyph> {
        if let Some(g) = self.glyphs.get(&(c, style)) {
            return *g;
        }
        let glyph = self.rasterize(c, style);
        self.glyphs.insert((c, style), glyph);
        glyph
    }

    fn image(&mut self, c: char, style: u8, family: &str) -> Option<(cosmic_text::CacheKey, cosmic_text::SwashImage)> {
        let mut tmp = [0u8; 4];
        self.shape_with(c.encode_utf8(&mut tmp), style, family);
        let buffer = if style & STYLE_SMALL != 0 {
            &self.small_buffer
        } else {
            &self.buffer
        };
        let key = buffer.layout_runs().next()?.glyphs.first()?.physical((0.0, 0.0), 1.0).cache_key;
        self.swash.get_image_uncached(&mut self.font_system, key).map(|i| (key, i))
    }

    fn rasterize(&mut self, c: char, style: u8) -> Option<Glyph> {
        let small = style & STYLE_SMALL != 0;
        let base = if small { self.small_top } else { self.baseline };
        // DirectWrite first: Windows hinting and ClearType. Emoji planes keep the color path below.
        if (c as u32) < 0x1F000 {
            if let Some(dw) = self.dwrite.as_mut() {
                // Box drawing stays grayscale: ClearType fringes would show at every cell seam.
                let box_drawing = ('\u{2500}'..='\u{259F}').contains(&c);
                let px = if small { self.small_px } else { self.font_px };
                let families = [
                    self.family.as_str(),
                    SYMBOL_FAMILY,
                    "Cascadia Mono",
                    "Consolas",
                    "MS Gothic",
                    "Malgun Gothic",
                    "Segoe UI",
                ];
                let dw_style =
                    (style & STYLE_BOLD != 0) as u8 * crate::dwrite::BOLD | (style & STYLE_ITALIC != 0) as u8 * crate::dwrite::ITALIC;
                if let Some(bm) = dw.glyph(&families, c, dw_style, px, self.cleartype && !box_drawing) {
                    let (x, y) = self.alloc(bm.w, bm.h)?;
                    self.uploads.push(Upload {
                        x,
                        y,
                        w: bm.w,
                        h: bm.h,
                        rgba: bm.rgba,
                    });
                    return Some(Glyph {
                        atlas: [x as f32, y as f32, bm.w as f32, bm.h as f32],
                        left: bm.left as f32,
                        top: base + bm.top as f32,
                        color: false,
                    });
                }
            }
        }
        let family = self.family.clone();
        let (_, mut image) = self.image(c, style, &family)?;
        // Symbols below the emoji planes (✳, ⏺) default to text style: prefer a monochrome font.
        if image.content == SwashContent::Color && (c as u32) < 0x1F000 {
            if let Some((_, mono)) = self
                .image(c, style, SYMBOL_FAMILY)
                .filter(|(_, i)| i.content != SwashContent::Color)
            {
                image = mono;
            }
        }
        let (w, h) = (image.placement.width, image.placement.height);
        if w == 0 || h == 0 {
            return None;
        }
        // Masks are stored with coverage in rgb (per subpixel, or equal for grayscale) and alpha = max.
        let (rgba, color) = match image.content {
            SwashContent::Mask => (image.data.iter().flat_map(|a| [*a, *a, *a, *a]).collect::<Vec<u8>>(), false),
            SwashContent::SubpixelMask => (
                image
                    .data
                    .chunks(4)
                    .flat_map(|p| [p[0], p[1], p[2], p[0].max(p[1]).max(p[2])])
                    .collect(),
                false,
            ),
            SwashContent::Color => (image.data, true),
        };
        let (x, y) = self.alloc(w, h)?;
        self.uploads.push(Upload { x, y, w, h, rgba });
        Some(Glyph {
            atlas: [x as f32, y as f32, w as f32, h as f32],
            left: image.placement.left as f32,
            top: base - image.placement.top as f32,
            color,
        })
    }

    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let p = &mut self.packer;
        if p.x + w + 1 > ATLAS_SIZE {
            p.x = 1;
            p.y += p.row_h + 1;
            p.row_h = 0;
        }
        if p.y + h + 1 > ATLAS_SIZE {
            // Atlas full: drop every glyph. The next frame rasterizes them again.
            self.clear();
            return None;
        }
        let pos = (p.x, p.y);
        p.x += w + 1;
        p.row_h = p.row_h.max(h);
        Some(pos)
    }
}
