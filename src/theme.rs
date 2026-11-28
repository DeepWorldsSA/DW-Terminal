use alacritty_terminal::vte::ansi::Rgb;

// Index space of alacritty_terminal::term::color::Colors (256 indexed + named extras).
pub const COLOR_COUNT: usize = 269;
pub const FOREGROUND: usize = 256;
pub const BACKGROUND: usize = 257;
const CURSOR: usize = 258;
const DIM_BLACK: usize = 259;
const BRIGHT_FOREGROUND: usize = 267;
const DIM_FOREGROUND: usize = 268;

/// One color per session, picked in order. Hues are spread to stay distinct side by side.
pub const TAB_COLORS: [Rgb; 8] = [
    rgb(0xd97757),
    rgb(0x8b7bff),
    rgb(0x4fc3c9),
    rgb(0x8fd16a),
    rgb(0xf06c9b),
    rgb(0xe8b84f),
    rgb(0x5b9cf6),
    rgb(0xc77dde),
];

pub struct Theme {
    pub name: &'static str,
    pub description: &'static str,
    pub colors: [Rgb; COLOR_COUNT],
    pub accent2: Rgb,
    /// Sidebar and settings card fill, drawn over the animated backdrop.
    pub panel: Rgb,
    /// Code block palette: keyword, function, string, builtin, number, other.
    pub syntax: [Rgb; 6],
}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb {
        r: m(a.r, b.r),
        g: m(a.g, b.g),
        b: m(a.b, b.b),
    }
}

struct Spec {
    name: &'static str,
    description: &'static str,
    ansi: [u32; 16],
    fg: u32,
    bg: u32,
    accent2: u32,
    panel: u32,
}

const SPECS: [Spec; 5] = [
    Spec {
        name: "Ember",
        description: "Warm dark, Claude orange",
        ansi: [
            0x1d1b22, 0xe5686a, 0x8fc77e, 0xe8c07d, 0x7aa2f7, 0xc49bf0, 0x6fc5c9, 0xcfc8bb, 0x5b5866, 0xff8a8c, 0xa8e08f, 0xffd68f,
            0x9ab8ff, 0xd9b6ff, 0x8fe0e3, 0xf5f1e8,
        ],
        fg: 0xe9e4da,
        bg: 0x111016,
        accent2: 0x6a5cff,
        panel: 0x0a0a0d,
    },
    Spec {
        name: "Abyss",
        description: "Deep blue night",
        ansi: [
            0x18203a, 0xff6b81, 0x7ee08f, 0xffcb6b, 0x6fa8ff, 0xc792ea, 0x5ce1e6, 0xc8d3f5, 0x4a5578, 0xff8fa0, 0xa3f0b0, 0xffe08f,
            0x9cc4ff, 0xddb3ff, 0x8ff0f3, 0xeef3ff,
        ],
        fg: 0xd6deeb,
        bg: 0x0c1120,
        accent2: 0x2bd4c4,
        panel: 0x080c17,
    },
    Spec {
        name: "Grove",
        description: "Forest green, soft contrast",
        ansi: [
            0x1a241d, 0xe27a6f, 0x8fcf7a, 0xe6c46e, 0x6fb3c9, 0xc49ad6, 0x6fd1b0, 0xcbd8c4, 0x52665a, 0xf29a90, 0xb0e89a, 0xf5d98f,
            0x92cde0, 0xdcb8ec, 0x92e8cc, 0xf2f7ee,
        ],
        fg: 0xdfe8d8,
        bg: 0x0f1712,
        accent2: 0xd4a84f,
        panel: 0x09100c,
    },
    Spec {
        name: "Graphite",
        description: "Neutral gray, minimal",
        ansi: [
            0x232425, 0xe46a6a, 0x9cc47e, 0xe2bf72, 0x6aa8e8, 0xc27fd9, 0x5cb8bf, 0xc8c8c8, 0x5c6066, 0xf08a8a, 0xb8da9e, 0xf0d496,
            0x90c2f2, 0xd9a3ea, 0x84cfd5, 0xf5f5f5,
        ],
        fg: 0xdcdcdc,
        bg: 0x151617,
        accent2: 0x4fb3ff,
        panel: 0x0e0f10,
    },
    Spec {
        name: "Paper",
        description: "Light, warm off-white",
        ansi: [
            0x2b2a28, 0xc0392b, 0x3d8b37, 0xa86f00, 0x2f62c4, 0x8e44ad, 0x1f8a8a, 0x6b6862, 0x8a8580, 0xe04f3e, 0x4fa847, 0xc98a00,
            0x4a7fe0, 0xa45bc7, 0x2aa6a6, 0x3a3834,
        ],
        fg: 0x2b2a28,
        bg: 0xf6f3ec,
        accent2: 0x5b4fd6,
        panel: 0xebe6da,
    },
];

impl Theme {
    pub fn all() -> Vec<Theme> {
        SPECS.iter().map(Self::build).collect()
    }

    pub fn index_of(themes: &[Theme], name: &str) -> usize {
        themes.iter().position(|t| t.name.eq_ignore_ascii_case(name)).unwrap_or(0)
    }

    fn build(spec: &Spec) -> Self {
        let mut colors = [Rgb::default(); COLOR_COUNT];
        for (i, hex) in spec.ansi.iter().enumerate() {
            colors[i] = rgb(*hex);
        }
        // xterm 6x6x6 cube, then the 24-step gray ramp.
        let level = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
        for i in 0..216 {
            colors[16 + i] = Rgb {
                r: level(i / 36),
                g: level((i / 6) % 6),
                b: level(i % 6),
            };
        }
        for i in 0..24 {
            let v = (8 + i * 10) as u8;
            colors[232 + i] = Rgb { r: v, g: v, b: v };
        }
        let (fg, bg) = (rgb(spec.fg), rgb(spec.bg));
        colors[FOREGROUND] = fg;
        colors[BACKGROUND] = bg;
        colors[CURSOR] = TAB_COLORS[0];
        // Dim colors fade toward the background, so they work on light and dark themes.
        for i in 0..8 {
            colors[DIM_BLACK + i] = mix(colors[i], bg, 0.35);
        }
        colors[BRIGHT_FOREGROUND] = mix(fg, if spec.bg > spec.fg { rgb(0) } else { rgb(0xffffff) }, 0.5);
        colors[DIM_FOREGROUND] = mix(fg, bg, 0.35);
        let light = spec.bg > spec.fg;
        let syntax = if light {
            [
                rgb(0x7c4dff),
                rgb(0x1e66f5),
                rgb(0x40a02b),
                rgb(0x179299),
                rgb(0xd35400),
                rgb(0xd20f8c),
            ]
        } else {
            [
                rgb(0xc792ea),
                rgb(0x82aaff),
                rgb(0xc3e88d),
                rgb(0x89ddff),
                rgb(0xf78c6c),
                rgb(0xff9cac),
            ]
        };
        Self {
            name: spec.name,
            description: spec.description,
            colors,
            accent2: rgb(spec.accent2),
            panel: rgb(spec.panel),
            syntax,
        }
    }
}

pub fn to_linear4(c: Rgb, a: f32) -> [f32; 4] {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, a]
}
