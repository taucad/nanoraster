// A thin shell from a distance that overestimates, as an ear is often
// modelled: an approximate ellipsoid scooped by an offset one, which leaves a
// curved wall about 0.9 units thick. A plain sphere trace steps into the wall
// and shades the point it lands on. The material is red where a hit lies
// inside the solid, so a wrong-depth hit shows in the picture.
fn ellipsoid(p: vec3f, r: vec3f) -> f32 {
  let k0 = length(p / r);
  let k1 = length(p / (r * r));
  return k0 * (k0 - 1.0) / max(k1, 1e-6);
}

fn sdf(p: vec3f) -> f32 {
  let outer = ellipsoid(p, vec3f(5.0, 2.6, 15.0));
  let inner = ellipsoid(p - vec3f(0.0, -1.7, 1.5), vec3f(3.6, 2.0, 12.5));
  return max(outer, -inner);
}

struct Paint { color: vec3f, roughness: f32, metallic: f32 }

fn material(p: vec3f) -> Paint {
  return Paint(select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), sdf(p) < -0.05), 0.6, 0.0);
}
