// The Tau viewer's ground bake (`ground-shadow-bake.ts`): the caster drawn
// once per light sample, sheared onto the floor, each sample on its own depth
// layer so a texel counts it once; the contact seam seen from just under the
// floor; and the separable 9-tap blur over both.

struct Bake {
    // xyz = basis axis; across.w = floor level, along.w = the cut below the
    // floor, up.w = one sample's weight.
    across: vec4<f32>,
    along: vec4<f32>,
    up: vec4<f32>,
    // xy = footprint centre on (across, along), z = half the quad's side;
    // w = the seam camera's level.
    center: vec4<f32>,
    // x = the seam's depth range.
    seam: vec4<f32>,
    // xy = shear per unit height, z = depth layer.
    samples: array<vec4<f32>, 64>,
}

@group(0) @binding(0) var<uniform> bake: Bake;

struct ProjectionOut {
    @builtin(position) position: vec4<f32>,
    @location(0) height: f32,
}

fn bake_position(point: vec3<f32>, depth: f32) -> vec4<f32> {
    let coordinates = vec2<f32>(dot(point, bake.across.xyz), dot(point, bake.along.xyz)) - bake.center.xy;
    return vec4<f32>(coordinates / bake.center.z, depth, 1.0);
}

@vertex
fn vs_projection(@location(0) position: vec3<f32>, @builtin(instance_index) instance: u32) -> ProjectionOut {
    let sample = bake.samples[instance];
    let height = dot(position, bake.up.xyz) - bake.across.w;
    var out: ProjectionOut;
    out.position = bake_position(position - (bake.across.xyz * sample.x + bake.along.xyz * sample.y) * height, sample.z);
    out.height = height;
    return out;
}

@fragment
fn fs_projection(in: ProjectionOut) -> @location(0) vec4<f32> {
    if (in.height <= bake.along.w) { discard; }
    return vec4<f32>(bake.up.w);
}

@vertex
fn vs_seam(@location(0) position: vec3<f32>) -> ProjectionOut {
    let distance = (dot(position, bake.up.xyz) - bake.center.w) / bake.seam.x;
    var out: ProjectionOut;
    out.position = bake_position(position, distance);
    out.height = distance;
    return out;
}

// Nearest surface wins; its closeness to the floor, squared.
@fragment
fn fs_seam(in: ProjectionOut) -> @location(0) vec4<f32> {
    let near = saturate(1.0 - in.height);
    return vec4<f32>(near * near);
}

struct BlurOut { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }

@vertex
fn vs_blur(@builtin(vertex_index) index: u32) -> BlurOut {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: BlurOut;
    out.position = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
    return out;
}

@group(0) @binding(0) var blur_source: texture_2d<f32>;
@group(0) @binding(1) var blur_sampler: sampler;
// xy = one tap's step in uv.
@group(0) @binding(2) var<uniform> blur_step: vec4<f32>;

@fragment
fn fs_blur(in: BlurOut) -> @location(0) vec4<f32> {
    let kernel = array<f32, 5>(0.051, 0.0918, 0.12245, 0.1531, 0.1633);
    var sum = vec4<f32>(0.0);
    for (var tap = -4; tap <= 4; tap++) {
        sum += textureSampleLevel(blur_source, blur_sampler, in.uv + blur_step.xy * f32(tap), 0.0)
            * kernel[4 - abs(tap)];
    }
    return sum;
}
