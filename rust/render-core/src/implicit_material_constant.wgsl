
// No `material` in the caller's source: one material for the whole surface.
fn nr_material(p: vec3<f32>) -> nr_Surface {
    return nr_Surface(nr_implicit.color, nr_implicit.roughness, nr_implicit.metallic);
}
