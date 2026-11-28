// Appended to shader.wgsl when the GPU supports dual-source blending:
// each color channel blends with its own subpixel coverage (ClearType-like text).
struct DualOut {
    @location(0) @blend_src(0) color: vec4f,
    @location(0) @blend_src(1) blend: vec4f,
};

@fragment
fn fs_cell_dual(in: CellOut) -> DualOut {
    let s = shade(in);
    return DualOut(vec4f(s.color, s.cov.a), s.cov);
}
