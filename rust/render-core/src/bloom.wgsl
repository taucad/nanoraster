// three.js r184's `BloomNode` over the light sources' emission: a luminosity
// high pass at half resolution, five separable Gaussian blur levels, each half
// the size of the last, and a weighted composite at half resolution. Sizes,
// kernels, weights and sample positions are BloomNode's; the Tau viewer runs
// it with threshold 0, so the high pass only removes luminance below 0.01.

struct Bloom {
    // 1 / this pass's target size, and the blur direction (x or y).
    inv_size: vec2<f32>,
    direction: vec2<f32>,
    // Kernel radius: taps 0..kernel on each side.
    kernel: u32,
    strength: f32,
    radius: f32,
    // Gaussian coefficients, four per vector.
    coefficients: array<vec4<f32>, 6>,
}

@group(0) @binding(0) var<uniform> bloom: Bloom;
@group(0) @binding(1) var level0: texture_2d<f32>;
@group(0) @binding(2) var level1: texture_2d<f32>;
@group(0) @binding(3) var level2: texture_2d<f32>;
@group(0) @binding(4) var level3: texture_2d<f32>;
@group(0) @binding(5) var level4: texture_2d<f32>;
@group(0) @binding(6) var linear: sampler;

struct BloomOut { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }

@vertex
fn vs_bloom(@builtin(vertex_index) index: u32) -> BloomOut {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: BloomOut;
    out.position = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
    return out;
}

@fragment
fn fs_bloom_bright(in: BloomOut) -> @location(0) vec4<f32> {
    let texel = textureSampleLevel(level0, linear, in.uv, 0.0);
    let luminance = dot(texel.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return mix(vec4<f32>(0.0), texel, smoothstep(0.0, 0.01, luminance));
}

fn coefficient(index: u32) -> f32 {
    return bloom.coefficients[index / 4u][index % 4u];
}

@fragment
fn fs_bloom_blur(in: BloomOut) -> @location(0) vec4<f32> {
    var sum = textureSampleLevel(level0, linear, in.uv, 0.0).rgb * coefficient(0u);
    for (var i = 1u; i < bloom.kernel; i++) {
        let offset = bloom.direction * bloom.inv_size * f32(i);
        let first = textureSampleLevel(level0, linear, in.uv + offset, 0.0).rgb;
        let second = textureSampleLevel(level0, linear, in.uv - offset, 0.0).rgb;
        sum += (first + second) * coefficient(i);
    }
    return vec4<f32>(sum, 1.0);
}

fn level_weight(factor: f32) -> f32 {
    return mix(factor, 1.2 - factor, bloom.radius);
}

@fragment
fn fs_bloom_composite(in: BloomOut) -> @location(0) vec4<f32> {
    let sum = level_weight(1.0) * textureSampleLevel(level0, linear, in.uv, 0.0)
        + level_weight(0.8) * textureSampleLevel(level1, linear, in.uv, 0.0)
        + level_weight(0.6) * textureSampleLevel(level2, linear, in.uv, 0.0)
        + level_weight(0.4) * textureSampleLevel(level3, linear, in.uv, 0.0)
        + level_weight(0.2) * textureSampleLevel(level4, linear, in.uv, 0.0);
    // Saturate at the half-float maximum rather than overflow to infinity.
    return min(sum * bloom.strength, vec4<f32>(65504.0));
}
