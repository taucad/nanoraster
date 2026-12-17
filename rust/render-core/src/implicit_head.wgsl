// Implicit-surface pass, part 1 of 2: NanoRaster's declarations. The module
// is the caller's WGSL unmodified (first, so compiler positions are the
// caller's own), this file, `lighting.wgsl` (the same text the mesh module
// includes), one of the two `implicit_material_*.wgsl` files, one of the two
// `implicit_gradient_*.wgsl` files and `implicit_tail.wgsl`.
//
// The caller's source defines `fn sdf(p: vec3f) -> f32` and may define
// `fn material(p: vec3f)` returning a struct with `color: vec3f` (linear RGB),
// `roughness: f32` and `metallic: f32`, and, when `march.gradient` asks for
// it, `fn gradient(p: vec3f) -> vec4f`. It declares no entry point and no
// resource binding, and no module-scope name that starts with `nr_`. It reads
// its images through the fixed names below.

struct nr_Light {
    direction: vec3<f32>,
    color: vec3<f32>,
}

struct nr_PositionalLight {
    position: vec4<f32>,
    axis: vec4<f32>,
    radiance: vec4<f32>,
}

// `Frame` of `shader.wgsl`, member for member: both modules read one buffer.
struct nr_Frame {
    view_projection: mat4x4<f32>,
    view: mat4x4<f32>,
    viewport: vec4<f32>,
    lights: array<nr_Light, 8>,
    light_count: u32,
    ambient: f32,
    exposure: f32,
    environment: f32,
    section_planes: array<vec4<f32>, 8>,
    section_count: u32,
    clip_surfaces: u32,
    clip_lines: u32,
    orthographic: u32,
    background: vec4<f32>,
    display: vec4<f32>,
    line_color: vec4<f32>,
    positional: array<nr_PositionalLight, 4>,
    ground: vec4<f32>,
    ground_occlusion: vec4<f32>,
}

@group(0) @binding(0) var<uniform> nr_frame: nr_Frame;

// One implicit surface. Its group takes the place of the mesh material's, so
// the surface draws as its bounding box through the mesh draw path.
struct nr_Implicit {
    local_to_world: mat4x4<f32>,
    world_to_local: mat4x4<f32>,
    bounds_min: vec3<f32>,
    // Most `sdf` evaluations along one ray.
    max_steps: u32,
    bounds_max: vec3<f32>,
    // Fraction of the returned distance each step advances; 1 for an exact
    // or conservative distance, less for a function that overestimates.
    step_scale: f32,
    // The constant material, read when the source defines no `material`.
    color: vec3<f32>,
    roughness: f32,
    metallic: f32,
    // A ray stops when `sdf` falls below this, in the surface's own units.
    hit_distance: f32,
    // Offset of the four normal taps around the hit.
    normal_offset: f32,
    // Halvings of the bracket a step that crossed the surface leaves behind;
    // 0 takes the sample past the surface as the hit.
    bisections: u32,
    // Step multiple while the safe spheres overlap; 1 never relaxes.
    relaxation: f32,
    // 1: a ray out of steps searches the rest of its interval and is drawn as
    // surface; 0: it is background.
    unresolved: u32,
    reserved: vec2<f32>,
}

@group(1) @binding(0) var<uniform> nr_implicit: nr_Implicit;

// The caller's images, by position in its list: image `i` is
// `nr_image_2d_<i>` or `nr_image_3d_<i>` as its dimension says, sampled with
// `nr_image_sampler_<i>` (its filter and address mode). Every other slot holds
// a 1 x 1 placeholder. Sample with `textureSampleLevel` or read with
// `textureLoad`: `textureSample` is not allowed inside the march's loop.
@group(1) @binding(1) var nr_image_2d_0: texture_2d<f32>;
@group(1) @binding(2) var nr_image_2d_1: texture_2d<f32>;
@group(1) @binding(3) var nr_image_2d_2: texture_2d<f32>;
@group(1) @binding(4) var nr_image_2d_3: texture_2d<f32>;
@group(1) @binding(5) var nr_image_3d_0: texture_3d<f32>;
@group(1) @binding(6) var nr_image_3d_1: texture_3d<f32>;
@group(1) @binding(7) var nr_image_3d_2: texture_3d<f32>;
@group(1) @binding(8) var nr_image_3d_3: texture_3d<f32>;
@group(1) @binding(9) var nr_image_sampler_0: sampler;
@group(1) @binding(10) var nr_image_sampler_1: sampler;
@group(1) @binding(11) var nr_image_sampler_2: sampler;
@group(1) @binding(12) var nr_image_sampler_3: sampler;

struct nr_Object {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
}

@group(2) @binding(0) var<uniform> nr_object: nr_Object;

// What NanoRaster shades at a hit.
struct nr_Surface {
    color: vec3<f32>,
    roughness: f32,
    metallic: f32,
}
