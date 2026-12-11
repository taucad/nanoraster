
// The output composite for a gradient background, built only for requests
// that ask for one: the frame over the background, as `fs_output`, then the
// light sources' glow, as `fs_output_glow`.

struct SceneOutput {
    // xy = gradient line direction over its length in pixels, z = the line
    // parameter at the origin, w = stop count (u32 bits).
    gradient: vec4<f32>,
    // Premultiplied display-sRGB stop colours.
    stops: array<vec4<f32>, 8>,
    offsets: array<vec4<f32>, 2>,
}

@group(3) @binding(8) var<uniform> scene_output: SceneOutput;

override OUTPUT_GRADIENT: bool = false;
override OUTPUT_GLOW: bool = false;

// Interleaved gradient noise in [0, 1) at a pixel, the Tau viewer's dither.
fn pixel_noise(position: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(position, vec2<f32>(0.06711056, 0.00583715))));
}

fn stop_offset(index: u32) -> f32 {
    return scene_output.offsets[index / 4u][index % 4u];
}

// The background at a pixel in linear straight alpha: the gradient, each span
// blending its two stops in display sRGB as the viewer's backdrop does, with
// half an 8-bit step of dither, or the flat background.
fn scene_background(position: vec2<f32>) -> vec4<f32> {
    if (!OUTPUT_GRADIENT) {
        return frame.background;
    }
    let t = dot(position, scene_output.gradient.xy) + scene_output.gradient.z;
    var value = scene_output.stops[0];
    for (var i = 1u; i < bitcast<u32>(scene_output.gradient.w); i++) {
        let start = stop_offset(i - 1u);
        // A positive span keeps its own width; coincident stops step.
        let width = stop_offset(i) - start;
        value = mix(value, scene_output.stops[i], clamp((t - start) / select(0.000001, width, width > 0.0), 0.0, 1.0));
    }
    let display = value.rgb / max(value.a, 0.000001) + (pixel_noise(position) - 0.5) / 255.0;
    return vec4<f32>(srgb_decode(display), value.a);
}

// `over_background` over a per-pixel background.
fn over_scene_background(in: ScreenOut, background: vec4<f32>) -> vec4<f32> {
    let color = textureLoad(composite_scene, vec2<i32>(in.position.xy), 0);
    if (color.a == 1.0 || color.a == 0.0 || background.a == 0.0) {
        return color + background * vec4<f32>(vec3<f32>(background.a), 1.0) * (1.0 - color.a);
    }
    let straight = color.rgb / color.a;
    let frame_encoded = min(srgb_encode(straight) * color.a, vec3<f32>(1.0));
    let alpha = color.a + background.a * (1.0 - color.a);
    let encoded = min(frame_encoded + srgb_encode(background.rgb) * background.a * (1.0 - color.a), vec3<f32>(1.0));
    return vec4<f32>(srgb_decode(encoded / alpha) * alpha, alpha);
}

@fragment
fn fs_output_scene(in: ScreenOut) -> @location(0) vec4<f32> {
    var color = over_scene_background(in, scene_background(in.position.xy));
    if (OUTPUT_GLOW) {
        let glow = saturate(tone_map(textureSampleLevel(glow_scene, scene_sampler, in.uv, 0.0).rgb,
            frame.exposure, bitcast<u32>(frame.display.y)));
        let coverage = max(glow.r, max(glow.g, glow.b));
        color = vec4<f32>(color.rgb * (1.0 - glow) + glow, color.a + coverage * (1.0 - color.a));
    }
    return color;
}
