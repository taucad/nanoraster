
// The caller's `gradient(p)`: its `xyz` where `w` says it is valid, the four
// taps of `nr_normal` elsewhere.
fn nr_gradient(p: vec3<f32>, offset: f32) -> vec3<f32> {
    let g = gradient(p);
    if (g.w > 0.5 && dot(g.xyz, g.xyz) > 0.0) { return g.xyz; }
    return nr_normal(p, offset);
}
