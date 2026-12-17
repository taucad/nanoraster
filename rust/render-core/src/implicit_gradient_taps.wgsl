
// No caller gradient: the four taps of `nr_normal` give the hit's normal.
fn nr_gradient(p: vec3<f32>, offset: f32) -> vec3<f32> {
    return nr_normal(p, offset);
}
