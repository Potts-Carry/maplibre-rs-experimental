struct Output {
    @location(0) out_color: vec4<f32>,
};

struct TranslucentPatternUniforms {
    floor_coords: vec4<f32>,
    floor_style: vec4<f32>,
    wall_coords: vec4<f32>,
    wall_style: vec4<f32>,
    flags: vec4<f32>,
    metrics: vec4<f32>,
};

@group(1) @binding(0) var<uniform> tpat: TranslucentPatternUniforms;
@group(1) @binding(1) var floor_pattern_tex: texture_2d<f32>;
@group(1) @binding(2) var wall_pattern_tex: texture_2d<f32>;
@group(1) @binding(3) var tpat_sampler: sampler;

fn apply_extrusion_ao(color: vec4<f32>, v_ao: vec3<f32>) -> vec4<f32> {
    if v_ao.y <= 0.0 {
        return color;
    }
    let t = smoothstep(0.0, max(v_ao.z, 0.001), max(v_ao.x, 0.0));
    let factor = mix(1.0, 1.0 - 0.5 * v_ao.y, 1.0 - t);
    return vec4<f32>(color.rgb * factor, color.a);
}

fn eval_sdf_sample(
    is_floor: bool,
    uv: vec2<f32>,
    px: f32,
    texel_bias: f32,
    clamp_v: bool,
    far_fade_start: f32,
    far_fade_end: f32,
) -> vec2<f32> {
    let wrapped = vec2<f32>(
        fract(uv.x),
        select(fract(uv.y), clamp(uv.y, texel_bias, 1.0 - texel_bias), clamp_v),
    );
    let texel = select(
        textureSampleLevel(wall_pattern_tex, tpat_sampler, wrapped, 0.0),
        textureSampleLevel(floor_pattern_tex, tpat_sampler, wrapped, 0.0),
        is_floor,
    );
    var stroke = 0.0;
    if texel.r > 0.002 {
        let dist_r = max((1.0 - texel.r) * 0.25 - texel_bias, 0.0);
        let fade = 1.0 - smoothstep(far_fade_start, far_fade_end, px);
        stroke = (1.0 - smoothstep(0.25, 1.15, dist_r / px)) * fade;
    }
    var accent = 0.0;
    if texel.g > 0.002 {
        let dist_g = max((1.0 - texel.g) * 0.25, 0.0);
        let dot_r = max(0.015, px * 0.78);
        accent = (1.0 - smoothstep(dot_r - px * 0.7, dot_r + px * 0.7, dist_g))
            * (1.0 - smoothstep(0.07, 0.24, px));
    }
    let tone = texel.b;
    let alpha_mask = max(stroke * 0.65, max(accent, tone));
    let tint_mask = max(stroke * 0.60, max(accent, tone));
    return vec2<f32>(alpha_mask, tint_mask);
}

fn eval_sdf_pattern(
    is_floor: bool,
    uv: vec2<f32>,
    pixel: vec2<f32>,
    coords: vec4<f32>,
    texel_bias: f32,
    aspect: f32,
) -> vec3<f32> {
    let clamp_v = !is_floor && coords.y <= 0.0;
    let px_base = select(
        max(length(pixel * vec2<f32>(1.0, aspect)) * 0.7071, 0.00001),
        select(
            max(pixel.y, 0.00001),
            max(pixel.x, 0.00001),
            coords.x > 0.0 && coords.y <= 0.0,
        ),
        !is_floor && (coords.x <= 0.0 || coords.y <= 0.0),
    );
    let target_px = coords.z;
    let max_octaves = coords.w;
    if target_px > 0.0 && max_octaves > 0.0 {
        let lod = clamp(log2(max(px_base * target_px, 0.001)), -max_octaves, 0.0);
        let level = floor(lod);
        let frac = lod - level;
        let s0 = exp2(-level);
        let s1 = max(s0 * 0.5, 1.0);
        let blend = select(smoothstep(0.15, 0.85, frac), 0.0, level >= -0.5);
        let o0 = eval_sdf_sample(is_floor, uv * s0, px_base * s0, texel_bias, clamp_v, 0.025, 0.12);
        let o1 = eval_sdf_sample(is_floor, uv * s1, px_base * s1, texel_bias, clamp_v, 0.025, 0.12);
        return vec3<f32>(mix(o0, o1, blend), px_base);
    }
    let m = eval_sdf_sample(is_floor, uv, px_base, texel_bias, clamp_v, 0.05, 0.22);
    return vec3<f32>(m, px_base);
}

fn eval_rgba_pattern(
    is_floor: bool,
    uv: vec2<f32>,
    pixel: vec2<f32>,
    coords: vec4<f32>,
    texel_bias: f32,
    aspect: f32,
) -> vec4<f32> {
    let clamp_v = !is_floor && coords.y <= 0.0;
    let wrapped = vec2<f32>(
        fract(uv.x),
        select(fract(uv.y), clamp(uv.y, texel_bias, 1.0 - texel_bias), clamp_v),
    );
    let target_px = coords.z;
    let max_octaves = coords.w;
    if target_px > 0.0 && max_octaves > 0.0 {
        let px_base = max(length(pixel * vec2<f32>(1.0, aspect)) * 0.7071, 0.00001);
        let lod = clamp(log2(max(px_base * target_px, 0.001)), -max_octaves, 0.0);
        let level = floor(lod);
        let frac = lod - level;
        let s0 = exp2(-level);
        let s1 = max(s0 * 0.5, 1.0);
        let blend = select(smoothstep(0.15, 0.85, frac), 0.0, level >= -0.5);
        let w0 = vec2<f32>(fract(uv.x * s0), select(fract(uv.y * s0), clamp(uv.y * s0, texel_bias, 1.0 - texel_bias), clamp_v));
        let w1 = vec2<f32>(fract(uv.x * s1), select(fract(uv.y * s1), clamp(uv.y * s1, texel_bias, 1.0 - texel_bias), clamp_v));
        let t0 = select(
            textureSampleLevel(wall_pattern_tex, tpat_sampler, w0, 0.0),
            textureSampleLevel(floor_pattern_tex, tpat_sampler, w0, 0.0),
            is_floor,
        );
        let t1 = select(
            textureSampleLevel(wall_pattern_tex, tpat_sampler, w1, 0.0),
            textureSampleLevel(floor_pattern_tex, tpat_sampler, w1, 0.0),
            is_floor,
        );
        return mix(t0, t1, blend);
    }
    return select(
        textureSampleLevel(wall_pattern_tex, tpat_sampler, wrapped, 0.0),
        textureSampleLevel(floor_pattern_tex, tpat_sampler, wrapped, 0.0),
        is_floor,
    );
}

fn shade_face_pattern(
    color: vec4<f32>,
    is_floor: bool,
    uv: vec2<f32>,
    pixel: vec2<f32>,
) -> vec4<f32> {
    let mode = select(tpat.flags.y, tpat.flags.x, is_floor);
    if mode <= 0.5 {
        return color;
    }
    let coords = select(tpat.wall_coords, tpat.floor_coords, is_floor);
    let style = select(tpat.wall_style, tpat.floor_style, is_floor);
    let texel_bias = select(tpat.flags.w, tpat.flags.z, is_floor);
    let aspect = select(tpat.metrics.y, tpat.metrics.x, is_floor);
    let base_rgb = color.rgb / max(color.a, 0.0001);

    if mode > 1.5 {
        let res = eval_sdf_pattern(is_floor, uv, pixel, coords, texel_bias, aspect);
        let grazing = select(
            0.0,
            clamp((res.z * 2.0 - 0.02) * 3.5, 0.0, 0.35),
            is_floor && coords.z > 0.0,
        );
        let alpha = min(style.w, color.a * (style.x + grazing + style.y * res.x));
        let tint = mix(base_rgb, vec3<f32>(1.0), style.z * res.y);
        return vec4<f32>(tint * alpha, alpha);
    }

    let texel = eval_rgba_pattern(is_floor, uv, pixel, coords, texel_bias, aspect);
    let tex_rgb = texel.rgb / max(texel.a, 0.0001);
    let alpha = min(style.w, color.a * (style.x + style.y * texel.a));
    let tint = mix(base_rgb, tex_rgb, clamp(style.z * texel.a, 0.0, 1.0));
    return vec4<f32>(tint * alpha, alpha);
}

@fragment
fn main(
    @location(0) v_color: vec4<f32>,
    @location(1) v_ao: vec3<f32>,
    @location(2) v_shell: vec3<f32>,
    @location(4) horizon_distance: f32,
) -> Output {
    // Evaluate derivatives before diverging on face kind.
    let pixel = max(fwidth(v_shell.xy), vec2<f32>(0.00001));
    let lit = apply_extrusion_ao(v_color, v_ao);
    var out_color = lit;
    if v_shell.z > 0.5 && v_shell.z < 1.5 {
        out_color = shade_face_pattern(lit, true, v_shell.xy, pixel);
    } else if v_shell.z >= 1.5 && v_shell.z < 2.5 {
        out_color = shade_face_pattern(lit, false, v_shell.xy, pixel);
    } else if v_shell.z >= 2.5 && v_shell.z < 3.5 {
        out_color = lit * 0.32;
    } else if v_shell.z >= 3.5 && v_shell.z < 4.5 {
        out_color = lit * 0.14;
    } else if v_shell.z >= 4.5 {
        out_color = lit * 0.22;
    }
    if horizon_distance < 0.0 {
        discard;
    }
    return Output(out_color);
}
