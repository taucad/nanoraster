
// The caller's `material(p)`: any struct with these three members.
fn nr_material(p: vec3<f32>) -> nr_Surface {
    let m = material(p);
    return nr_Surface(m.color, m.roughness, m.metallic);
}
