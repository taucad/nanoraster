// Implicit-surface pass, part 2 of 2: the march, the shading of a hit and the
// entry points. Image-based lighting is `lighting.wgsl`, the text the mesh
// module includes; the direct-light loop repeats `fs_mesh` of `shader.wgsl`
// for a plain glTF metallic-roughness material (no maps, IOR 1.5, no
// extension layer) so an implicit surface and its mesh light alike.

const nr_PI: f32 = 3.14159265359;

struct nr_BoxOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local_position: vec3<f32>,
}

// The bounding box, back faces only: the fragment is where the ray leaves it.
@vertex
fn nr_vs_implicit(@location(0) position: vec3<f32>) -> nr_BoxOut {
    var out: nr_BoxOut;
    out.position = nr_frame.view_projection * (nr_object.model * vec4<f32>(position, 1.0));
    // Past an explicit far plane the exit face would be clipped away with the
    // surface in front of it: hold it on that plane. The fragment writes its
    // own depth, and screen position and `local_position` stay the exit's.
    out.position.z = min(out.position.z, out.position.w);
    out.local_position = position;
    return out;
}

struct nr_Hit {
    hit: bool,
    // The ray starts inside the surface where a section plane cuts it: the
    // hit is that plane's cap, not the surface.
    cap: bool,
    // Hit position and outward normal in the surface's own space.
    position: vec3<f32>,
    normal: vec3<f32>,
    direction: vec3<f32>,
    steps: u32,
}

// Four tetrahedral taps as one call site in a loop, so `sdf` is inlined once.
fn nr_normal(p: vec3<f32>, offset: f32) -> vec3<f32> {
    var n = vec3<f32>(0.0);
    for (var i = 0u; i < 4u; i++) {
        let k = vec3<f32>(f32(((i + 3u) >> 1u) & 1u), f32((i >> 1u) & 1u), f32(i & 1u)) * 2.0 - 1.0;
        n += k * sdf(p + k * offset);
    }
    return n;
}

// Uniform samples an unresolved ray takes over the rest of its interval.
const nr_SEARCH_SAMPLES: u32 = 24u;

// Share of a held safe radius that a step takes.
const nr_HELD_SHARE: f32 = 0.5;

// Sphere-trace the ray that leaves the box at `exit`, from where it enters.
// With surfaces clipped, the ray marches only through the part every section
// plane keeps (as `fs_mesh` discards the rest), so it sees past a cut.
//
// A step that lands past the surface (a field that overestimates its
// distance carries it into the solid) has bracketed the surface between the
// last two samples: the march halves that bracket `bisections` times and hits
// its solid end, on the surface, instead of shading the point it landed on.
// With `relaxation` above 1 a step goes that many safe radii while the safe
// spheres at its two ends overlap; where they do not, the march returns to
// the safe step and relaxes no more (Keinert et al. 2014). A safe radius that
// grew by more than the ray travelled since the last sample may overstate the
// distance (a scaled ellipsoid does near its centre) and step over a thin wall:
// it is held to that growth, the step takes `nr_HELD_SHARE` of it, and the ray
// relaxes no more. A radius that keeps to the growth steps in full again, so a
// cautious distance that loosens loses a few steps, not half of each.
// A ray that runs out of steps has proved only the space behind it empty: by `unresolved` it is
// background, or it samples the rest of its interval `nr_SEARCH_SAMPLES` times,
// bisects the first sign change and otherwise takes its closest approach, as
// surface. `sdf` keeps one call site: march, bisection and search share it.
fn nr_trace(exit: vec3<f32>) -> nr_Hit {
    let view = nr_frame.view;
    let rotation = mat3x3<f32>(view[0].xyz, view[1].xyz, view[2].xyz);
    var origin: vec3<f32>;
    var direction: vec3<f32>;
    var t_max: f32;
    if (nr_frame.orthographic != 0u) {
        // Every ray runs along the camera's forward axis, world -Z of the view.
        let forward = -vec3<f32>(view[0].z, view[1].z, view[2].z);
        direction = normalize((nr_implicit.world_to_local * vec4<f32>(forward, 0.0)).xyz);
        t_max = 2.0 * length(nr_implicit.bounds_max - nr_implicit.bounds_min);
        origin = exit - direction * t_max;
    } else {
        let eye = -(view[3].xyz * rotation);
        origin = (nr_implicit.world_to_local * vec4<f32>(eye, 1.0)).xyz;
        let span = exit - origin;
        t_max = length(span);
        direction = span / max(t_max, 1e-20);
    }
    let inverse = 1.0 / direction;
    let a = (nr_implicit.bounds_min - origin) * inverse;
    let b = (nr_implicit.bounds_max - origin) * inverse;
    let low = min(a, b);
    var t = max(max(low.x, max(low.y, low.z)), 0.0);
    var cut = -1;
    var empty = false;
    if (nr_frame.clip_surfaces != 0u) {
        for (var i = 0u; i < nr_frame.section_count; i++) {
            // The world plane in the surface's space: a row vector times the
            // local-to-world matrix.
            let plane = nr_frame.section_planes[i] * nr_implicit.local_to_world;
            let along = dot(plane.xyz, direction);
            let height = dot(plane.xyz, origin) + plane.w;
            if (along > 0.0) {
                let enter = -height / along;
                if (enter > t) { t = enter; cut = i32(i); }
            } else if (along < 0.0) {
                t_max = min(t_max, -height / along);
            } else if (height < 0.0) {
                empty = true;
            }
        }
    }
    var hit = false;
    var cap = false;
    // The eye is inside the solid: march through it to where the ray leaves.
    var inside = false;
    // March samples; bisection and search samples are not counted.
    var steps = 0u;
    if (!empty && t <= t_max) {
        let bisections = nr_implicit.bisections;
        let search = select(0u, nr_SEARCH_SAMPLES, nr_implicit.unresolved != 0u);
        // The last march sample, its distance and its scaled safe radius.
        var t_prev = t;
        var r_prev = 0.0;
        var omega = nr_implicit.relaxation;
        var relaxed = false;
        // The last safe radius, held to what the ray's travel allows.
        var r_held = 3.0e37;
        // The bracket [low, high] being halved, and the halvings left.
        var refine = 0u;
        var low = 0.0;
        var high = 0.0;
        var searching = false;
        var search_dt = 0.0;
        var search_left = 0u;
        // The march sample nearest the surface for its pixel footprint, which
        // grows with `t` in perspective and is constant in orthographic.
        var close_ratio = 3.0e38;
        var close_t = t;
        var unresolved = false;
        let footprint = select(1.0, 0.0, nr_frame.orthographic != 0u);
        // March and search bisect at most once: one bracket ends the ray.
        for (var i = 0u; i < nr_implicit.max_steps + search + bisections; i++) {
            if (refine == 0u && !searching && steps == nr_implicit.max_steps) {
                // Out of steps: background, or a search of what is left.
                if (search == 0u) { break; }
                searching = true;
                search_left = search;
                search_dt = (t_max - t_prev) / f32(search);
                if (!(search_dt > 0.0)) {
                    unresolved = true;
                    break;
                }
                t = t_prev + search_dt;
            }
            let d = sdf(origin + direction * t);
            if (refine > 0u) {
                if (select(d, -d, inside) > 0.0) { low = t; } else { high = t; }
                refine -= 1u;
                t = select(0.5 * (low + high), high, refine == 0u);
                if (refine == 0u) {
                    hit = true;
                    break;
                }
                continue;
            }
            if (searching) {
                // Only a sign change brackets the surface; every march sample
                // before it was outside.
                if (select(d, -d, inside) <= 0.0) {
                    if (bisections == 0u) {
                        hit = true;
                        break;
                    }
                    low = t - search_dt;
                    high = t;
                    refine = bisections;
                    t = 0.5 * (low + high);
                    continue;
                }
                search_left -= 1u;
                if (search_left == 0u) {
                    unresolved = true;
                    break;
                }
                t += search_dt;
                continue;
            }
            let first = steps == 0u;
            steps += 1u;
            inside = inside || (first && t <= 0.0 && cut < 0 && d < 0.0);
            let distance = select(d, -d, inside);
            // The relaxed step left a gap between the two safe spheres:
            // back to the safe step from the last sample.
            if (relaxed && abs(distance) * nr_implicit.step_scale + r_prev < t - t_prev) {
                omega = 1.0;
                relaxed = false;
                t = t_prev + r_prev;
                continue;
            }
            relaxed = false;
            // Past the surface: [t_prev, t] holds it.
            if (!first && bisections > 0u && distance < -nr_implicit.hit_distance) {
                low = t_prev;
                high = t;
                refine = bisections;
                t = 0.5 * (low + high);
                continue;
            }
            if (distance < nr_implicit.hit_distance) {
                hit = true;
                // Inside the solid where a plane opened it: the cut face.
                cap = first && cut >= 0 && d < 0.0;
                break;
            }
            let ratio = distance / max(mix(1.0, t, footprint), 1e-30);
            if (ratio < close_ratio) {
                close_ratio = ratio;
                close_t = t;
            }
            var radius = distance * nr_implicit.step_scale;
            let r_most = r_held + (t - t_prev);
            var share = 1.0;
            if (radius > r_most * 1.001 + nr_implicit.hit_distance) {
                radius = r_most;
                share = nr_HELD_SHARE;
                omega = 1.0;
            }
            r_held = radius;
            t_prev = t;
            r_prev = radius * share;
            relaxed = omega > 1.0 && !inside;
            t += r_prev * select(1.0, omega, relaxed);
            if (t > t_max) {
                // A relaxed step past the end retries as a safe one.
                if (!relaxed || t_prev + r_prev > t_max) { break; }
                omega = 1.0;
                relaxed = false;
                t = t_prev + r_prev;
            }
        }
        if (unresolved) {
            t = close_t;
            hit = true;
        }
    }
    let position = origin + direction * t;
    var normal = -direction;
    if (cap) {
        let plane = nr_frame.section_planes[u32(cut)] * nr_implicit.local_to_world;
        normal = -normalize(plane.xyz);
    } else if (hit) {
        let gradient = nr_gradient(position, nr_implicit.normal_offset);
        // Seen from inside, the face turns toward the eye as a double-sided
        // mesh's back face does.
        if (dot(gradient, gradient) > 0.0) { normal = select(1.0, -1.0, inside) * normalize(gradient); }
    }
    return nr_Hit(hit, cap, position, normal, direction, steps);
}

struct nr_ViewHit {
    world: vec3<f32>,
    view_position: vec3<f32>,
    view_normal: vec3<f32>,
    depth: f32,
}

fn nr_view_hit(hit: nr_Hit) -> nr_ViewHit {
    let world = (nr_implicit.local_to_world * vec4<f32>(hit.position, 1.0)).xyz;
    // Normals take the inverse transpose: a row vector times `world_to_local`.
    let world_normal = normalize((vec4<f32>(hit.normal, 0.0) * nr_implicit.world_to_local).xyz);
    let clip = nr_frame.view_projection * vec4<f32>(world, 1.0);
    return nr_ViewHit(
        world,
        (nr_frame.view * vec4<f32>(world, 1.0)).xyz,
        normalize((nr_frame.view * vec4<f32>(world_normal, 0.0)).xyz),
        clip.z / clip.w,
    );
}

// A hit outside the camera's near and far planes is clipped, as a mesh is.
fn nr_clipped(at: nr_ViewHit) -> bool {
    return !(at.depth >= 0.0 && at.depth <= 1.0);
}

struct nr_ColorOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn nr_fs_implicit(in: nr_BoxOut) -> nr_ColorOut {
    let hit = nr_trace(in.local_position);
    let at = nr_view_hit(hit);
    let n = at.view_normal;
    // As `fs_mesh`: screen-space normal change widens the highlight. A miss
    // carries a finite normal, so its neighbours' derivatives stay finite.
    let dxy = max(abs(dpdx(n)), abs(dpdy(n)));
    let geometry_roughness = max(max(dxy.x, dxy.y), dxy.z);
    // A cap is drawn by `nr_fs_implicit_cap` in the display pass, as mesh caps are.
    if (!hit.hit || hit.cap || nr_clipped(at)) { discard; }
    let surface = nr_material(hit.position);
    let v = select(normalize(-at.view_position), vec3<f32>(0.0, 0.0, 1.0), nr_frame.orthographic != 0u);
    let nv = max(dot(n, v), 0.0001);
    let base = max(surface.color, vec3<f32>(0.0));
    let metal = saturate(surface.metallic);
    let rough = min(max(surface.roughness, 0.0525) + geometry_roughness, 1.0);
    let alpha = rough * rough;
    let dielectric_f0 = vec3<f32>(0.04);
    let f0 = mix(dielectric_f0, base, metal);
    let f90 = vec3<f32>(1.0);
    let diffuse = base * (1.0 - metal);
    let fab_v = nr_dfg(rough, nv);
    var diffuse_light = diffuse * nr_frame.ambient;
    var specular_light = vec3<f32>(0.0);
    if (nr_frame.environment > 0.0) {
        let single_d = nr_environment_brdf(dielectric_f0, f90, fab_v);
        let single_m = nr_environment_brdf(base, f90, fab_v);
        let multi_d = nr_multi_scatter(dielectric_f0, single_d, fab_v);
        let multi_m = nr_multi_scatter(base, single_m, fab_v);
        let irradiance = nr_room_radiance(n, 1.0) * nr_frame.environment;
        specular_light += nr_environment_radiance(v, n, rough) * nr_frame.environment * mix(single_d, single_m, metal)
            + irradiance * mix(multi_d, multi_m, metal);
        diffuse_light += diffuse * irradiance * (1.0 - single_d - multi_d);
    }
    // `GROUND_OCCLUSION` of `fs_mesh`, on the indirect light only; a frame
    // without it carries zero strength.
    if (nr_frame.ground_occlusion.y > 0.0) {
        let height = max(dot(at.world, nr_frame.ground.xyz) - nr_frame.ground.w, 0.0);
        let world_n = (transpose(nr_frame.view) * vec4<f32>(n, 0.0)).xyz;
        let downward = saturate(0.5 - 0.5 * dot(world_n, nr_frame.ground.xyz));
        let ao = 1.0 - nr_frame.ground_occlusion.y * exp(-height / nr_frame.ground_occlusion.x)
            * mix(nr_frame.ground_occlusion.z, 1.0, downward);
        diffuse_light *= ao;
        specular_light *= saturate(pow(nv + ao, exp2(-16.0 * rough - 1.0)) - 1.0 + ao);
    }
    let positional_count = bitcast<u32>(nr_frame.display.w);
    for (var i = 0u; i < nr_frame.light_count + positional_count; i++) {
        var l: vec3<f32>;
        var radiance: vec3<f32>;
        if (i < nr_frame.light_count) {
            l = nr_frame.lights[i].direction;
            radiance = nr_frame.lights[i].color;
        } else {
            let light = nr_frame.positional[i - nr_frame.light_count];
            let to_light = light.position.xyz - at.view_position;
            let distance_squared = dot(to_light, to_light);
            l = to_light / max(sqrt(distance_squared), 0.000001);
            let cone = saturate((dot(-l, light.axis.xyz) - light.position.w)
                / max(light.axis.w - light.position.w, 0.000001));
            let spot = select(1.0, cone * cone * (3.0 - 2.0 * cone), light.radiance.w > 0.0);
            radiance = light.radiance.rgb * (spot / max(distance_squared, 0.01));
        }
        let nl = max(dot(n, l), 0.0);
        let h = normalize(v + l);
        let f = f0 + (f90 - f0) * pow(1.0 - clamp(dot(v, h), 0.0, 1.0), 5.0);
        // `anisotropic_ggx` of `physical.wgsl` at zero anisotropy.
        let nh = max(dot(n, h), 0.0);
        let scaled = alpha * alpha * (1.0 - nh * nh) + alpha * alpha * alpha * alpha * nh * nh;
        let w = (alpha * alpha) / max(scaled, 1e-12);
        let distribution = alpha * alpha * w * w / nr_PI;
        let gv = nl * sqrt(alpha * alpha * max(1.0 - dot(n, v) * dot(n, v), 0.0) + nv * nv);
        let gl = nv * sqrt(alpha * alpha * max(1.0 - dot(n, l) * dot(n, l), 0.0) + nl * nl);
        let ggx = distribution * 0.5 / max(gv + gl, 0.00001);
        diffuse_light += diffuse / nr_PI * radiance * nl;
        specular_light += (f * ggx + nr_direct_multi_scatter(f0, f90, fab_v, nr_dfg(rough, nl))) * radiance * nl;
    }
    // Keep the Rgba16Float scene finite, as `fs_mesh` does.
    let color = min(diffuse_light + specular_light, vec3<f32>(65504.0));
    return nr_ColorOut(vec4<f32>(color, 1.0), at.depth);
}

struct nr_AoDepthOut {
    @location(0) depth: f32,
    @location(1) normal: vec2<f32>,
    @builtin(frag_depth) frag_depth: f32,
}

// `encode_ao_normal` of `shader.wgsl`.
fn nr_encode_ao_normal(normal: vec3<f32>) -> vec2<f32> {
    let projected = normal / max(abs(normal.x) + abs(normal.y) + abs(normal.z), 0.000001);
    let signs = select(vec2<f32>(-1.0), vec2<f32>(1.0), projected.xy >= vec2<f32>(0.0));
    let folded = (1.0 - abs(projected.yx)) * signs;
    return (select(folded, projected.xy, projected.z >= 0.0) * 0.5 + 0.5) * (254.0 / 255.0) + 1.0 / 255.0;
}

// The AO pass's view depth and shading normal, as `fs_ao_depth` writes them.
@fragment
fn nr_fs_implicit_ao_depth(in: nr_BoxOut) -> nr_AoDepthOut {
    let hit = nr_trace(in.local_position);
    let at = nr_view_hit(hit);
    if (!hit.hit || hit.cap || nr_clipped(at)) { discard; }
    return nr_AoDepthOut(at.view_position.z, nr_encode_ao_normal(at.view_normal), at.depth);
}

// The ground trace (`ground_trace.rs`): the box drawn orthographically along
// the floor's up axis, one fragment per floor cell, each a vertical ray with
// the picture's own march. The hit's world position and 1, or zero for a
// proven miss; an unresolved ray is surface, as the picture draws it.
@fragment
fn nr_fs_implicit_ground(in: nr_BoxOut) -> @location(0) vec4<f32> {
    let hit = nr_trace(in.local_position);
    if (!hit.hit) { return vec4<f32>(0.0); }
    let world = nr_implicit.local_to_world * vec4<f32>(hit.position, 1.0);
    return vec4<f32>(world.xyz / world.w, 1.0);
}

// `material_colors` of `section.rs`: the cap's fill is the surface colour 20
// sRGB steps lighter, its stripes 35 steps darker.
fn nr_srgb_step(linear: vec3<f32>, delta: f32) -> vec3<f32> {
    let c = saturate(linear);
    let encoded = select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
    let shifted = clamp(round(encoded * 255.0) + delta, vec3<f32>(0.0), vec3<f32>(255.0)) / 255.0;
    return select(pow((shifted + 0.055) / 1.055, vec3<f32>(2.4)), shifted / 12.92, shifted <= vec3<f32>(0.04045));
}

struct nr_CapOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

// The section cap where a plane opens the solid, drawn after the display
// transform like `fs_cap`: unlit, the surface's own colour at the cut, with
// `fs_cap`'s stripes on the plane's `plane_basis` axes.
@fragment
fn nr_fs_implicit_cap(in: nr_BoxOut) -> nr_CapOut {
    let hit = nr_trace(in.local_position);
    let at = nr_view_hit(hit);
    let world_normal = -normalize((vec4<f32>(hit.normal, 0.0) * nr_implicit.world_to_local).xyz);
    let helper = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(world_normal.z) < 0.9);
    let u = normalize(cross(helper, world_normal));
    let v = normalize(cross(world_normal, u));
    let surface = nr_material(hit.position);
    let coordinate = dot(vec2<f32>(dot(at.world, u), dot(at.world, v)), vec2<f32>(0.70710678));
    let phase = fract(coordinate / nr_frame.viewport.w);
    let distance = min(phase, 1.0 - phase) * nr_frame.viewport.w;
    let half_width = nr_frame.viewport.w * 0.1;
    let antialias = max(fwidth(distance), 0.000001);
    let stripe = 1.0 - smoothstep(half_width - antialias, half_width + antialias, distance);
    let color = mix(nr_srgb_step(surface.color, 20.0), nr_srgb_step(surface.color, -35.0), stripe);
    // After the derivatives, which every fragment of the quad must reach.
    if (!hit.cap || nr_clipped(at)) { discard; }
    return nr_CapOut(vec4<f32>(color, 1.0), at.depth);
}
