
// `fs_mesh`'s single colour target, for scenes without a visible light source.
struct MeshTargets {
    @location(0) color: vec4<f32>,
}

fn mesh_targets(color: vec4<f32>, emission: vec3<f32>) -> MeshTargets {
    return MeshTargets(color);
}
