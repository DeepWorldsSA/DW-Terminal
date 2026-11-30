struct Globals {
    screen: vec2f,
    time: f32,
    focus: f32,
    cursor: vec4f,
    bg: vec4f,
    accent: vec4f,
    accent2: vec4f,
    ui_time: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
    text_ratios: vec4f,
    text_contrast: vec4f,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var atlas: texture_2d<f32>;

// ---------- Background: slow aurora, cursor halo, vignette, dither ----------

struct BgOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_bg(@builtin(vertex_index) i: u32) -> BgOut {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var o: BgOut;
    o.pos = vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv;
    return o;
}

fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(12.9898, 78.233))) * 43758.5453);
}

fn blob(p: vec2f, c: vec2f, r: f32) -> f32 {
    let d = length(p - c);
    return exp(-d * d / (r * r));
}

@fragment
fn fs_bg(in: BgOut) -> @location(0) vec4f {
    let aspect = g.screen.x / g.screen.y;
    let p = vec2f(in.uv.x * aspect, in.uv.y);
    let t = g.time * 0.06;

    var col = g.bg.rgb;
    let b1 = blob(p, vec2f(aspect * (0.15 + 0.10 * sin(t * 1.3)), 0.05 + 0.08 * cos(t * 0.9)), 0.55);
    let b2 = blob(p, vec2f(aspect * (0.85 + 0.08 * cos(t * 1.1)), 0.95 + 0.06 * sin(t * 1.7)), 0.60);
    let b3 = blob(p, vec2f(aspect * (0.55 + 0.20 * sin(t * 0.7)), 0.50 + 0.20 * cos(t * 0.5)), 0.45);
    let k = mix(0.55, 1.0, g.focus);
    col += g.accent.rgb * 0.075 * b1 * k;
    col += g.accent2.rgb * 0.065 * b2 * k;
    col += mix(g.accent.rgb, g.accent2.rgb, 0.5) * 0.03 * b3 * k;

    // Halo that follows the smoothed cursor.
    let frag = in.uv * g.screen;
    let c = g.cursor.xy + g.cursor.zw * 0.5;
    let d = max(abs(frag - c) - g.cursor.zw * 0.5, vec2f(0.0));
    col += g.accent.rgb * 0.04 * exp(-length(d) / 16.0) * g.focus;

    let v = in.uv - 0.5;
    col *= 1.0 - 0.35 * dot(v, v);
    col += (hash(frag + fract(g.time)) - 0.5) / 255.0;
    return vec4f(col, 1.0);
}

// ---------- Cells: one instanced quad per background, glyph or decoration ----------

struct Inst {
    @location(0) pos: vec2f,
    @location(1) size: vec2f,
    @location(2) uv: vec4f,
    @location(3) color: vec4f,
    @location(4) kind: u32,
};

struct CellOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) local: vec2f,
    @location(4) @interpolate(flat) params: vec4f,
};

@vertex
fn vs_cell(@builtin(vertex_index) i: u32, inst: Inst) -> CellOut {
    let corner = vec2f(f32(i & 1u), f32(i >> 1u));
    let world = inst.pos + corner * inst.size;
    var o: CellOut;
    o.pos = vec4f(world / g.screen * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
    o.uv = inst.uv.xy + corner * inst.uv.zw;
    o.color = inst.color;
    o.kind = inst.kind;
    o.local = (corner - 0.5) * inst.size;
    o.params = inst.uv;
    return o;
}

/// Color and coverage of a cell fragment. `cov.rgb` is per subpixel; `cov.a` is the plain alpha.
struct Shade {
    color: vec3f,
    cov: vec4f,
};

fn solid(color: vec3f, a: f32) -> Shade {
    return Shade(color, vec4f(a));
}

fn rounded_dist(local: vec2f, half: vec2f, r: f32) -> f32 {
    let q = abs(local) - half + vec2f(r);
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn shade(in: CellOut) -> Shade {
    switch in.kind {
        case 1u: {
            // Glyph mask: rgb holds one coverage per subpixel (equal channels for grayscale glyphs).
            // DirectWrite text correction: contrast boost, smaller for light text, then gamma alpha correction.
            let t = textureLoad(atlas, vec2i(in.uv), 0);
            let f = in.color.rgb;
            let k = g.text_contrast.x * clamp(dot(f, vec3f(0.30, 0.59, 0.11) * -4.0) + 3.0, 0.0, 1.0);
            let a = t.rgb * (k + 1.0) / (t.rgb * k + 1.0);
            let r = g.text_ratios;
            let corrected = a + a * (1.0 - a) * ((r.x * f + r.y) * a + (r.z * f + r.w));
            let cov = clamp(corrected, vec3f(0.0), vec3f(1.0)) * in.color.a;
            return Shade(in.color.rgb, vec4f(cov, max(cov.r, max(cov.g, cov.b))));
        }
        case 2u: {
            let t = textureLoad(atlas, vec2i(in.uv), 0);
            return solid(t.rgb, t.a * in.color.a);
        }
        case 3u: {
            // Rounded rect: params.xy is the half size, params.z the corner radius.
            // params.w flags square edges: 1 = top, 2 = bottom (a block cut by the screen edge).
            let cut = u32(in.params.w);
            if (cut & 4u) != 0u {
                // Elbow: the bottom-left corner of a large rounded rect, a stroke inside its edge.
                // params.w >> 3 is the stroke width in px.
                let big = 4096.0;
                let p = in.local - vec2f(big - in.params.x, in.params.y - big);
                let d = rounded_dist(p, vec2f(big), in.params.z);
                let t = f32(cut >> 3u);
                return solid(in.color.rgb, in.color.a * clamp(0.5 - d, 0.0, 1.0) * clamp(0.5 + d + t, 0.0, 1.0));
            }
            let square = ((cut & 1u) != 0u && in.local.y < 0.0) || ((cut & 2u) != 0u && in.local.y >= 0.0);
            let dist = rounded_dist(in.local, in.params.xy, select(in.params.z, 0.0, square));
            return solid(in.color.rgb, in.color.a * clamp(0.5 - dist, 0.0, 1.0));
        }
        case 4u: {
            // Finished row: a full rounded fill that breathes slowly. params.w = phase.
            let dist = rounded_dist(in.local, in.params.xy, in.params.z);
            let fill = clamp(0.5 - dist, 0.0, 1.0);
            let breath = smoothstep(0.0, 1.0, 0.5 - 0.5 * cos(g.ui_time * 6.2831853 / 7.0 + in.params.w));
            return solid(in.color.rgb, fill * (0.06 + 0.12 * breath) * in.color.a);
        }
        default: {
            return solid(in.color.rgb, in.color.a);
        }
    }
}

@fragment
fn fs_cell(in: CellOut) -> @location(0) vec4f {
    let s = shade(in);
    return vec4f(s.color, s.cov.a);
}
