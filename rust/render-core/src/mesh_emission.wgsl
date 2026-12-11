
// `fs_mesh`'s targets while a light source is visible: the colour and the
// Tau viewer's emissive target. Only light sources write their emission, by
// the peak channel against the threshold so a saturated lamp of any hue
// counts; a pixel that emits nothing never does. Glass and blended surfaces
// own nothing here unless they emit themselves, so a source behind them keeps
// its emission (the target blends source-over with alpha 0 or 1); every other
// surface replaces what it covers.
struct MeshTargets {
    @location(0) color: vec4<f32>,
    @location(1) emission: vec4<f32>,
}

fn mesh_targets(color: vec4<f32>, emission: vec3<f32>) -> MeshTargets {
    let peak = max(emission.r, max(emission.g, emission.b));
    let source = select(0.0, 1.0, peak > 0.0 && peak >= frame.display.z);
    let owner = select(1.0, 0.0, prim.transmission.x > 0.0 || prim.pbr.z == 2.0);
    return MeshTargets(color, vec4<f32>(emission * source, max(owner, source)));
}
