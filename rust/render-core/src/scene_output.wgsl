// The output composite for a gradient background or a ground, built only for
// requests that ask for one: the frame over the background, as `fs_output`,
// with the Tau viewer's floor composite (`ground-shadow-composite.ts`) and
// light pool (`ground-light-pool.ts`) under it, then the light sources' glow,
// as `fs_output_glow`.

struct SceneOutput {
    // xy = gradient line direction over its length in pixels, z = the line
    // parameter at the origin, w = stop count (u32 bits).
    gradient: vec4<f32>,
    // Premultiplied display-sRGB stop colours.
    stops: array<vec4<f32>, 8>,
    offsets: array<vec4<f32>, 2>,
    // The inverse view-projection, for the floor under each pixel.
    inverse_view_projection: mat4x4<f32>,
    // xyz = the camera's world position; w = pool light count (u32 bits).
    eye: vec4<f32>,
    // The floor basis; across.w and along.w = the footprint centre on them,
    // up.w = the floor level.
    across: vec4<f32>,
    along: vec4<f32>,
    up: vec4<f32>,
    // x = area quad side, y = contact quad side, z = floor quad half side,
    // w = the diagonal.
    sides: vec4<f32>,
    // xy = footprint half extents, z = floor light width, w = pool half side.
    footprint: vec4<f32>,
    // Display sRGB colour; a = layer opacity with its fades.
    shadow: vec4<f32>,
    light: vec4<f32>,
    // x = area gamma, y = contact opacity with its fades, z = pool exposure,
    // w = pool strength with its fade.
    layers: vec4<f32>,
    // Pool lights in world space: position (w = whether a spot), colour
    // times intensity, spot axis.
    pool_position: array<vec4<f32>, 4>,
    pool_color: array<vec4<f32>, 4>,
    pool_axis: array<vec4<f32>, 4>,
}

@group(3) @binding(8) var<uniform> scene_output: SceneOutput;
@group(3) @binding(9) var ground_area: texture_2d<f32>;
@group(3) @binding(10) var ground_contact: texture_2d<f32>;
@group(3) @binding(11) var scene_depth: texture_depth_2d;

override OUTPUT_GRADIENT: bool = false;
override OUTPUT_GLOW: bool = false;
override OUTPUT_GROUND: bool = false;

// Interleaved gradient noise in [0, 1) at a pixel, the Tau viewer's dither.
fn pixel_noise(position: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(position, vec2<f32>(0.06711056, 0.00583715))));
}

fn stop_offset(index: u32) -> f32 {
    return scene_output.offsets[index / 4u][index % 4u];
}

// The background at a pixel in display sRGB straight alpha: the gradient,
// each span blending its two stops in display sRGB as the viewer's backdrop
// does, with half an 8-bit step of dither, or the flat background.
fn display_background(position: vec2<f32>) -> vec4<f32> {
    if (!OUTPUT_GRADIENT) {
        return vec4<f32>(srgb_encode(frame.background.rgb), frame.background.a);
    }
    let t = dot(position, scene_output.gradient.xy) + scene_output.gradient.z;
    var value = scene_output.stops[0];
    for (var i = 1u; i < bitcast<u32>(scene_output.gradient.w); i++) {
        let start = stop_offset(i - 1u);
        // A positive span keeps its own width; coincident stops step.
        let width = stop_offset(i) - start;
        value = mix(value, scene_output.stops[i], clamp((t - start) / select(0.000001, width, width > 0.0), 0.0, 1.0));
    }
    return vec4<f32>(value.rgb / max(value.a, 0.000001) + (pixel_noise(position) - 0.5) / 255.0, value.a);
}

// The background in linear straight alpha.
fn scene_background(position: vec2<f32>) -> vec4<f32> {
    if (!OUTPUT_GRADIENT) {
        return frame.background;
    }
    let display = display_background(position);
    return vec4<f32>(srgb_decode(display.rgb), display.a);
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

// Where the pixel's ray meets the floor plane at `level`: the world point and
// its depth, or a depth past 1 when it does not within the depth range.
fn floor_point(position: vec2<f32>, level: f32) -> vec4<f32> {
    let ndc = vec2<f32>(position.x / frame.viewport.x * 2.0 - 1.0, 1.0 - position.y / frame.viewport.y * 2.0);
    let near = scene_output.inverse_view_projection * vec4<f32>(ndc, 0.0, 1.0);
    let far = scene_output.inverse_view_projection * vec4<f32>(ndc, 1.0, 1.0);
    let start = near.xyz / near.w;
    let span = far.xyz / far.w - start;
    let t = (level - dot(start, scene_output.up.xyz)) / dot(span, scene_output.up.xyz);
    let point = start + span * t;
    let clip = frame.view_projection * vec4<f32>(point, 1.0);
    return vec4<f32>(point, select(2.0, clip.z / clip.w, t >= 0.0 && t <= 1.0));
}

fn floor_center() -> vec3<f32> {
    return scene_output.across.xyz * scene_output.across.w + scene_output.along.xyz * scene_output.along.w
        + scene_output.up.xyz * scene_output.up.w;
}

fn edge_fade(coordinates: vec2<f32>) -> f32 {
    let offset = abs(coordinates - 0.5) * 2.0;
    return 1.0 - smoothstep(0.85, 1.0, max(offset.x, offset.y));
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// One floor layer: display straight colour and its opacity.
struct Layer { color: vec3<f32>, opacity: f32 }

fn layer_over(under: vec4<f32>, layer: Layer) -> vec4<f32> {
    return vec4<f32>(layer.color * layer.opacity + under.rgb * (1.0 - layer.opacity),
        layer.opacity + under.a * (1.0 - layer.opacity));
}

// The floor composite at a pixel, over `under` (premultiplied linear). Over
// an opaque background it is the viewer's: the floor light, area shadow and
// seam mixed over the backdrop in display sRGB, then handed to the linear
// frame as one colour and the alpha that lands on its luminance. Over
// transparency the layers stack as premultiplied display colour in the
// encoded domain, as `over_background` blends.
fn ground_over(position: vec2<f32>, point: vec3<f32>, behind: vec4<f32>, under: vec4<f32>) -> vec4<f32> {
    let local = point - floor_center();
    let up = scene_output.up.xyz;
    let coordinates = vec2<f32>(dot(local, scene_output.across.xyz), dot(local, scene_output.along.xyz));
    if (max(abs(coordinates.x), abs(coordinates.y)) > scene_output.sides.z) {
        return under;
    }
    let facing = abs(dot(normalize(scene_output.eye.xyz - point), up));
    let grazing = smoothstep(0.03, 0.2, facing);
    let light_grazing = smoothstep(0.08, 0.5, facing);
    // Texel rows run down: `v` grows against `along`.
    let area_uv = vec2<f32>(coordinates.x, -coordinates.y) / scene_output.sides.x + 0.5;
    var area = max(textureSampleLevel(ground_area, scene_sampler, area_uv, 0.0).r, 0.0);
    area *= mix(0.8, 1.0, area);
    area *= edge_fade(area_uv);
    area = pow(area, scene_output.layers.x) * scene_output.shadow.a * grazing;
    let contact_uv = vec2<f32>(coordinates.x, -coordinates.y) / scene_output.sides.y + 0.5;
    let contact = max(textureSampleLevel(ground_contact, scene_sampler, contact_uv, 0.0).r, 0.0)
        * edge_fade(contact_uv) * scene_output.layers.y * grazing;
    let half_extents = scene_output.footprint.xy;
    let radius = min(half_extents.x, half_extents.y);
    let outside = abs(coordinates) - half_extents + radius;
    let distance = max(length(max(outside, vec2<f32>(0.0))) + min(max(outside.x, outside.y), 0.0) - radius, 0.0);
    let light = scene_output.light.a * exp(-pow(distance / scene_output.footprint.z, 2.0)) * light_grazing;
    let shadow = scene_output.shadow.rgb;
    let lit = scene_output.light.rgb;
    if (behind.a < 1.0) {
        var layers = layer_over(vec4<f32>(0.0), Layer(lit, light));
        layers = layer_over(layers, Layer(shadow, area));
        layers = layer_over(layers, Layer(shadow, contact));
        let encoded = select(srgb_encode(under.rgb / under.a) * under.a, vec3<f32>(0.0), under.a == 0.0);
        let alpha = layers.a + under.a * (1.0 - layers.a);
        let mixed = min(layers.rgb + encoded * (1.0 - layers.a), vec3<f32>(1.0));
        return vec4<f32>(srgb_decode(mixed / max(alpha, 0.000001)) * alpha, alpha);
    }
    let mixed_target = mix(mix(mix(behind.rgb, lit, light), shadow, area), shadow, contact) + (pixel_noise(position) - 0.5) / 255.0;
    let behind_linear = luminance(srgb_decode(behind.rgb));
    let target_linear = luminance(srgb_decode(saturate(mixed_target)));
    let shadow_linear = srgb_decode(shadow);
    let light_linear = srgb_decode(lit);
    let darkens = target_linear < behind_linear;
    let alpha = saturate(select(
        (target_linear - behind_linear) / max(luminance(light_linear) - behind_linear, 0.00001),
        (behind_linear - target_linear) / max(behind_linear - luminance(shadow_linear), 0.00001),
        darkens));
    if (alpha <= 0.0) {
        return under;
    }
    return vec4<f32>(mix(under.rgb, select(light_linear, shadow_linear, darkens), alpha), under.a);
}

// The pool of light from point and spot lights on the floor, added to the
// colour; over transparency it carries its own coverage, its peak channel.
fn pool_over(point: vec3<f32>, under: vec4<f32>) -> vec4<f32> {
    let up = scene_output.up.xyz;
    var irradiance = vec3<f32>(0.0);
    for (var i = 0u; i < bitcast<u32>(scene_output.eye.w); i++) {
        let to_light = scene_output.pool_position[i].xyz - point;
        let distance_squared = max(dot(to_light, to_light), 0.00000001);
        let towards = normalize(to_light);
        let cosine = max(dot(towards, up), 0.0);
        let cone = mix(1.0, smoothstep(0.0, 1.0, max(dot(-towards, scene_output.pool_axis[i].xyz), 0.0)),
            scene_output.pool_position[i].w);
        irradiance += scene_output.pool_color[i].rgb * (cosine * cone / distance_squared);
    }
    let local = point - floor_center();
    let reach = length(local - up * dot(local, up)) / scene_output.footprint.w;
    let grazing = smoothstep(0.08, 0.5, abs(dot(normalize(scene_output.eye.xyz - point), up)));
    let pool = (1.0 - exp(-irradiance * scene_output.layers.z))
        * (scene_output.layers.w * grazing * (1.0 - smoothstep(0.25, 1.0, reach)));
    return vec4<f32>(under.rgb + pool, under.a + max(pool.r, max(pool.g, pool.b)) * (1.0 - under.a));
}

// The floor and its pool over `under`, when the floor at this pixel passes
// (`front`) or fails the depth test against the frame.
fn floor_over(position: vec2<f32>, behind: vec4<f32>, under: vec4<f32>) -> vec4<f32> {
    let diagonal = scene_output.sides.w;
    let floor = floor_point(position, scene_output.up.w + 0.00002 * diagonal);
    var color = under;
    if (floor.w <= 1.0) {
        color = ground_over(position, floor.xyz, behind, color);
    }
    let pool = floor_point(position, scene_output.up.w + 0.00003 * diagonal);
    if (bitcast<u32>(scene_output.eye.w) > 0u && pool.w <= 1.0) {
        color = pool_over(pool.xyz, color);
    }
    return color;
}

@fragment
fn fs_output_scene(in: ScreenOut) -> @location(0) vec4<f32> {
    var background = scene_background(in.position.xy);
    var color: vec4<f32>;
    if (OUTPUT_GROUND) {
        // The floor draws after the model, depth-tested against it: under the
        // frame where the frame is nearer, over it where the floor is.
        let behind = display_background(in.position.xy);
        let depth = textureLoad(scene_depth, vec2<i32>(in.position.xy), 0);
        let floor = floor_point(in.position.xy, scene_output.up.w + 0.00002 * scene_output.sides.w);
        if (floor.w < depth) {
            color = floor_over(in.position.xy, behind, over_scene_background(in, background));
        } else {
            let under = floor_over(in.position.xy, behind,
                vec4<f32>(background.rgb * background.a, background.a));
            color = over_scene_background(in, vec4<f32>(under.rgb / max(under.a, 0.000001), under.a));
        }
    } else {
        color = over_scene_background(in, background);
    }
    if (OUTPUT_GLOW) {
        let glow = saturate(tone_map(textureSampleLevel(glow_scene, scene_sampler, in.uv, 0.0).rgb,
            frame.exposure, bitcast<u32>(frame.display.y)));
        let coverage = max(glow.r, max(glow.g, glow.b));
        color = vec4<f32>(color.rgb * (1.0 - glow) + glow, color.a + coverage * (1.0 - color.a));
    }
    return color;
}
