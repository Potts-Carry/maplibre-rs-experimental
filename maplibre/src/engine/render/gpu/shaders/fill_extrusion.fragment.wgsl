struct Output {
    @location(0) out_color: vec4<f32>,
};

// Only the pattern entry point reads these; the plain pipelines have no second bind group.
@group(1) @binding(0) var<uniform> pattern_size: vec4<f32>;
@group(1) @binding(1) var pattern_texture: texture_2d<f32>;
@group(1) @binding(2) var pattern_sampler: sampler;

fn apply_extrusion_ao(color: vec4<f32>, v_ao: vec3<f32>) -> vec4<f32> {
    if v_ao.y <= 0.0 {
        return color;
    }
    let t = smoothstep(0.0, max(v_ao.z, 0.001), max(v_ao.x, 0.0));
    let factor = mix(1.0, 1.0 - 0.5 * v_ao.y, 1.0 - t);
    return vec4<f32>(color.rgb * factor, color.a);
}

fn eval_hex_octave(p: vec2<f32>, px: f32) -> vec2<f32> {
    let r = vec2<f32>(1.0, 1.7320508);
    let h = r * 0.5;
    let a = p - r * floor(p / r) - h;
    let b = (p - h) - r * floor((p - h) / r) - h;
    let gv = select(b, a, dot(a, a) < dot(b, b));
    let ap = abs(gv);
    let hex_dist = 0.5 - max(dot(ap, vec2<f32>(0.5, 0.8660254)), ap.x);
    let far_fade = 1.0 - smoothstep(0.025, 0.12, px);
    let fine_hex = (1.0 - smoothstep(0.25, 1.15, hex_dist / px)) * far_fade;
    let dot_r = max(0.015, px * 0.78);
    let center_dot = (1.0 - smoothstep(dot_r - px * 0.7, dot_r + px * 0.7, length(gv)))
        * (1.0 - smoothstep(0.07, 0.22, px));
    return vec2<f32>(fine_hex, center_dot);
}

fn shade_lod_soft_hex(
    color: vec4<f32>, shell: vec3<f32>, pixel: vec2<f32>, is_wall: bool,
) -> vec4<f32> {
    let base_rgb = color.rgb / max(color.a, 0.0001);
    let r = vec2<f32>(1.0, 1.7320508);
    let p_base = shell.xy * r;
    let px_base = max(length(pixel * r) * 0.7071, 0.00001);
    let lod = clamp(log2(max(px_base * 95.0, 0.001)), -3.0, 0.0);
    let level = floor(lod);
    let frac = lod - level;
    let s0 = exp2(-level);
    let s1 = max(s0 * 0.5, 1.0);
    let blend = select(smoothstep(0.15, 0.85, frac), 0.0, level >= -0.5);
    let o0 = eval_hex_octave(p_base * s0, px_base * s0);
    let o1 = eval_hex_octave(p_base * s1, px_base * s1);
    let fine_hex = mix(o0.x, o1.x, blend);
    let center_dot = mix(o0.y, o1.y, blend);
    if is_wall {
        let pattern = max(fine_hex * 0.55, center_dot * 0.85);
        let alpha = min(0.48, color.a * (0.30 + 1.15 * pattern));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.26 * fine_hex + 0.44 * center_dot);
        return vec4<f32>(tint * alpha, alpha);
    }
    let grazing = clamp((px_base * 2.0 - 0.02) * 3.5, 0.0, 0.35);
    let pattern = max(fine_hex * 0.65, center_dot);
    let alpha = min(0.55, color.a * (0.78 + grazing + 1.45 * pattern));
    let tint = mix(base_rgb, vec3<f32>(1.0), 0.30 * fine_hex + 0.52 * center_dot);
    return vec4<f32>(tint * alpha, alpha);
}

fn shade_underside_pattern(color: vec4<f32>, shell: vec3<f32>, pixel: vec2<f32>) -> vec4<f32> {
    let base_rgb = color.rgb / max(color.a, 0.0001);
    let r = vec2<f32>(1.0, 1.7320508);
    let h = r * 0.5;
    let p = shell.xy * r;
    let a = p - r * floor(p / r) - h;
    let b = (p - h) - r * floor((p - h) / r) - h;
    let gv = select(b, a, dot(a, a) < dot(b, b));
    let px = max(length(pixel * r) * 0.7071, 0.00001);
    if shell.z < 7.5 {
        let ap = abs(gv);
        let hex_dist = 0.5 - max(dot(ap, vec2<f32>(0.5, 0.8660254)), ap.x);
        let edge = (1.0 - smoothstep(0.30, 1.35, hex_dist / px)) * (1.0 - smoothstep(0.06, 0.24, px));
        let alpha = min(0.58, color.a * (0.95 + 1.55 * edge));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.42 * edge);
        return vec4<f32>(tint * alpha, alpha);
    }
    if shell.z < 8.5 {
        let dot_r = max(0.022, px * 0.85);
        let dot_mask = (1.0 - smoothstep(dot_r - px * 0.75, dot_r + px * 0.75, length(gv)))
            * (1.0 - smoothstep(0.09, 0.28, px));
        let alpha = min(0.58, color.a * (0.62 + 2.60 * dot_mask));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.58 * dot_mask);
        return vec4<f32>(tint * alpha, alpha);
    }
    if shell.z < 9.5 {
        let c = abs(fract(shell.xy) - 0.5);
        let arm = 0.085;
        let h_bar = (1.0 - smoothstep(0.30, 1.25, c.y / pixel.y)) * (1.0 - smoothstep(arm - pixel.x, arm + pixel.x, c.x));
        let v_bar = (1.0 - smoothstep(0.30, 1.25, c.x / pixel.x)) * (1.0 - smoothstep(arm - pixel.y, arm + pixel.y, c.y));
        let cross = max(h_bar, v_bar) * (1.0 - smoothstep(0.07, 0.24, max(pixel.x, pixel.y)));
        let alpha = min(0.58, color.a * (0.66 + 2.35 * cross));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.54 * cross);
        return vec4<f32>(tint * alpha, alpha);
    }
    return shade_lod_soft_hex(color, shell, pixel, false);
}

fn shade_wall_pattern(color: vec4<f32>, shell: vec3<f32>, pixel: vec2<f32>) -> vec4<f32> {
    let base_rgb = color.rgb / max(color.a, 0.0001);
    if shell.z < 11.5 {
        let dist_m = min(shell.x, 1.0 - shell.x) * shell.y;
        let collar_m = clamp(shell.y * 0.14, 35.0, 160.0);
        let edge_prox = 1.0 - smoothstep(0.0, collar_m, dist_m);
        let edge_curve = edge_prox * edge_prox;
        let alpha = min(0.60, color.a * (0.12 + 1.35 * edge_curve));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.34 * edge_curve);
        return vec4<f32>(tint * alpha, alpha);
    }
    if shell.z < 12.5 {
        let alt_px = max(pixel.y, 0.00001);
        let d_500 = abs(fract(shell.y + 0.5) - 0.5) / alt_px;
        let d_1000 = abs(fract(shell.y * 0.5 + 0.5) - 0.5) / (alt_px * 0.5);
        let tick_500 = (1.0 - smoothstep(0.25, 1.15, d_500)) * (1.0 - smoothstep(0.10, 0.35, alt_px));
        let tick_1000 = (1.0 - smoothstep(0.35, 1.40, d_1000)) * (1.0 - smoothstep(0.08, 0.28, alt_px * 0.5));
        let contour = max(tick_500 * 0.55, tick_1000);
        let rim = abs(2.0 * shell.x - 1.0);
        let edge_curve = rim * rim * rim;
        let alpha = min(0.58, color.a * (0.18 + 0.85 * edge_curve + 1.25 * contour));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.20 * edge_curve + 0.45 * contour);
        return vec4<f32>(tint * alpha, alpha);
    }
    if shell.z < 13.5 {
        let u_px = max(pixel.x, 0.00001);
        let d_u = abs(fract(shell.x + 0.5) - 0.5) / u_px;
        let rim = abs(2.0 * shell.y - 1.0);
        let edge_curve = rim * rim * rim;
        let rib = (1.0 - smoothstep(0.25, 1.20, d_u))
            * (1.0 - smoothstep(0.05, 0.20, u_px))
            * (0.45 + 0.55 * edge_curve);
        let alpha = min(0.55, color.a * (0.24 + 0.78 * edge_curve + 1.05 * rib));
        let tint = mix(base_rgb, vec3<f32>(1.0), 0.16 * edge_curve + 0.38 * rib);
        return vec4<f32>(tint * alpha, alpha);
    }
    return shade_lod_soft_hex(color, shell, pixel, true);
}

fn shade_shell(color: vec4<f32>, shell: vec3<f32>, reciprocal_w: f32) -> vec4<f32> {
    // Evaluate derivatives on the quad before diverging on the interpolated face.
    let pixel = max(fwidth(shell.xy), vec2<f32>(0.00001));
    if shell.z < 0.5 {
        return color;
    }
    if shell.z < 1.5 {
        let start = clamp(shell.y, 0.2, 0.999);
        let fade = 1.0 - smoothstep(start, 1.0, shell.x);
        return color * (fade * fade * fade * fade);
    }
    if shell.z < 2.5 {
        let distance = abs(fract(shell.xy - 0.5) - 0.5) / pixel;
        let grid = (1.0 - smoothstep(vec2<f32>(0.2), vec2<f32>(1.35), distance))
            * (1.0 - smoothstep(vec2<f32>(0.06), vec2<f32>(0.22), pixel));
        let line = max(grid.x, grid.y);
        let alpha = min(0.75, color.a * (1.55 + 1.3 * line));
        let tint = mix(color.rgb / max(color.a, 0.0001), vec3<f32>(1.0), 0.48 * line);
        return vec4<f32>(tint * alpha, alpha);
    }
    if shell.z < 4.5 {
        return color * select(0.14, 0.32, shell.z < 3.5);
    }
    if shell.z < 6.5 {
        // Integrate only the column between the floor and the eye or published top.
        // An open column loses density with altitude and never draws a top surface.
        let depth = min(shell.x, shell.y / max(reciprocal_w, 1e-12));
        let finite = 0.9 * depth / (depth + 1600.0);
        let open = 1.3 * sqrt(depth / (depth + 5000.0));
        let alpha = 1.0 - exp(-color.a * select(finite, open, shell.z > 5.5));
        return vec4<f32>(color.rgb * alpha, alpha);
    }
    if shell.z < 10.5 {
        return shade_underside_pattern(color, shell, pixel);
    }
    return shade_wall_pattern(color, shell, pixel);
}

@fragment
fn translucent_main(
    @builtin(position) position: vec4<f32>,
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(2) v_shell: vec3<f32>,
    @location(4) horizon_distance: f32,
) -> Output {
    let color = shade_shell(apply_extrusion_ao(v_color, v_ao), v_shell, position.w);
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(color);
}

@fragment
fn main(
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(4) horizon_distance: f32,
) -> Output {
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(apply_extrusion_ao(v_color, v_ao));
}

@fragment
fn main_flat(
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
) -> Output {
    return Output(apply_extrusion_ao(v_color, v_ao));
}

@fragment
fn depth_flat() -> Output {
    return Output(vec4<f32>(0.0));
}

@fragment
fn depth_globe(
    @location(4) horizon_distance: f32,
) -> Output {
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(vec4<f32>(0.0));
}

@fragment
fn pattern_main(
    @location(1) v_ao: vec3<f32>,
    @location(4) horizon_distance: f32,
    @location(5) pattern_pixels: vec2<f32>,
    @location(6) @interpolate(flat) origin_upper: vec2<f32>,
    @location(8) @interpolate(flat) origin_lower: vec2<f32>,
    @location(7) lighting: vec4<f32>,
) -> Output {
    if horizon_distance < 0.0 {
        discard;
    }
    let size = pattern_size.xy;
    let upper = origin_upper - size * floor(origin_upper / size);
    let coarse = upper * 256.0 - size * floor(upper * 256.0 / size);
    let low = coarse * 256.0 + origin_lower;
    let offset = low - size * floor(low / size);
    let uv = fract((pattern_pixels + offset) / size);
    let texel = textureSample(pattern_texture, pattern_sampler, uv);
    // The image is premultiplied; the light and the opacity scale it as such.
    return Output(apply_extrusion_ao(texel * lighting, v_ao));
}
