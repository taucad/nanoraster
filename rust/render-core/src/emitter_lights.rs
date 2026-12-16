//! Point and spot lights derived from light sources: the Tau viewer's
//! `deriveEmitterLights`. One light per source material, from the world-space
//! triangles of its visible primitives.

use crate::{EmitterLights, PositionalLight, SpotCone, glb};
use glam::{Mat4, Vec3};

/// A spot just short of a hemisphere, as the viewer's: three clamps the cone
/// below 90°.
pub(crate) const PATCH_CONE_DEGREES: f32 = 90.0 * 0.98;

/// One light-source primitive instance, summed in world space once per scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct EmitterPatch {
    pub(crate) node_index: usize,
    pub(crate) mesh_index: usize,
    pub(crate) primitive_index: usize,
    /// glTF material index; triangles gather by it.
    pub(crate) material: Option<usize>,
    /// Emissive colour times strength.
    pub(crate) emission: Vec3,
    pub(crate) area: f32,
    /// Triangle centroids weighted by area.
    pub(crate) weighted_centroid: Vec3,
    /// Triangle normals weighted by area.
    pub(crate) weighted_normal: Vec3,
}

/// Every emitting triangle primitive instance of `scene`, in world space.
pub(crate) fn patches(scene: &glb::Scene) -> Vec<EmitterPatch> {
    let mut patches = Vec::new();
    for instance in &scene.instances {
        let mesh = &scene.meshes[instance.mesh_index];
        for primitive in &mesh.primitives {
            if primitive.mode != glb::MODE_TRIANGLES || primitive.material.emission_peak() <= 0.0 {
                continue;
            }
            let (area, weighted_centroid, weighted_normal) =
                world_sums(instance.model, &primitive.positions, &primitive.indices);
            let emissive = primitive.material.emissive;
            patches.push(EmitterPatch {
                node_index: instance.source_node_index,
                mesh_index: mesh.source_index,
                primitive_index: primitive.source_index,
                material: primitive.material.source_index,
                emission: Vec3::new(emissive[0], emissive[1], emissive[2]),
                area,
                weighted_centroid,
                weighted_normal,
            });
        }
    }
    patches
}

/// Area, area-weighted centroid sum and area-weighted normal sum of the
/// triangles, transformed by `model`. Degenerate triangles count for nothing.
fn world_sums(model: Mat4, positions: &[f32], indices: &[u32]) -> (f32, Vec3, Vec3) {
    let point = |index: u32| {
        let at = index as usize * 3;
        model.transform_point3(Vec3::new(
            positions[at],
            positions[at + 1],
            positions[at + 2],
        ))
    };
    let mut sums = (0.0, Vec3::ZERO, Vec3::ZERO);
    for corners in indices.as_chunks::<3>().0 {
        let [a, b, c] = corners.map(point);
        let cross = (b - a).cross(c - a);
        let area = cross.length() * 0.5;
        if area > 0.0 {
            sums.0 += area;
            sums.1 += (a + b + c) / 3.0 * area;
            sums.2 += cross / cross.length() * area;
        }
    }
    sums
}

/// The view's derived lights in world space, strongest first: one per source
/// material whose visible triangles have area, at most `limit`.
pub(crate) fn derive<'a>(
    patches: impl IntoIterator<Item = &'a EmitterPatch>,
    threshold: f32,
    params: EmitterLights,
    limit: usize,
) -> Vec<PositionalLight> {
    // Materials in first-seen order, as the viewer's `Map` keeps them.
    let mut groups: Vec<(Vec3, f32, Vec3, Vec3)> = Vec::new();
    // Group slot by glTF material index plus one (0 for the default material).
    let mut slots: Vec<Option<usize>> = Vec::new();
    for patch in patches {
        let peak = patch.emission.max_element();
        if !(peak > 0.0 && peak >= threshold) {
            continue;
        }
        let key = patch.material.map_or(0, |index| index + 1);
        if slots.len() <= key {
            slots.resize(key + 1, None);
        }
        let slot = *slots[key].get_or_insert_with(|| {
            groups.push((patch.emission, 0.0, Vec3::ZERO, Vec3::ZERO));
            groups.len() - 1
        });
        let group = &mut groups[slot];
        group.1 += patch.area;
        group.2 += patch.weighted_centroid;
        group.3 += patch.weighted_normal;
    }
    let mut lights: Vec<PositionalLight> = groups
        .into_iter()
        .filter(|group| group.1 > 0.0)
        .map(|(emission, area, centroid, normal)| {
            let peak = emission.max_element();
            // A zero mean normal has no direction to aim along, whatever the
            // directionality: it stays a point light.
            let directionality = normal.length() / area;
            let patch = directionality > 0.0 && directionality >= params.patch_directionality;
            PositionalLight {
                position: (centroid / area).to_array(),
                color: (emission / peak).to_array(),
                intensity: peak * area * if patch { 1.0 } else { 0.25 } * params.gain,
                spot: patch.then(|| SpotCone {
                    direction: normal.normalize().to_array(),
                    angle_degrees: PATCH_CONE_DEGREES,
                    penumbra: 1.0,
                }),
            }
        })
        .collect();
    lights.sort_by(|left, right| right.intensity.total_cmp(&left.intensity));
    lights.truncate(limit.min(params.max_lights as usize));
    lights
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::Material;

    fn primitive(
        positions: Vec<f32>,
        indices: Vec<u32>,
        emissive: [f32; 3],
        material: usize,
    ) -> glb::Primitive {
        glb::Primitive {
            source_index: 0,
            mode: glb::MODE_TRIANGLES,
            normals: Vec::new(),
            positions,
            indices,
            surface_attributes: Vec::new(),
            material: Material {
                emissive: [emissive[0], emissive[1], emissive[2], 0.0],
                source_index: Some(material),
                ..Material::default()
            },
        }
    }

    /// A 2×2 quad in the z = 0 plane facing +z, and a closed unit-half cube.
    fn scene() -> glb::Scene {
        let quad = primitive(
            vec![
                -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
            ],
            vec![0, 1, 2, 0, 2, 3],
            [2.0, 1.0, 0.0],
            0,
        );
        let cube = primitive(
            vec![
                -1.0, -1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0, -1.0, -1.0,
                1.0, 1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -1.0, 1.0, 1.0,
            ],
            vec![
                0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5, 0, 1, 5, 0,
                5, 4, 3, 7, 6, 3, 6, 2,
            ],
            [1.0, 1.0, 1.0],
            1,
        );
        let mut dim = cube.clone();
        dim.material.emissive = [0.5, 0.5, 0.5, 0.0];
        dim.material.source_index = Some(2);
        let mut line = quad.clone();
        line.mode = glb::MODE_LINES;
        let mut unlit = quad.clone();
        unlit.material.anisotropy[3] = 1.0;
        let instance = |mesh_index, model| glb::MeshInstance {
            source_node_index: mesh_index,
            mesh_index,
            model,
            normal_matrix: Mat4::IDENTITY,
        };
        glb::Scene {
            meshes: vec![
                glb::MeshAsset {
                    source_index: 0,
                    manifold: None,
                    primitives: vec![quad, line, unlit, dim],
                },
                glb::MeshAsset {
                    source_index: 1,
                    manifold: None,
                    primitives: vec![cube],
                },
            ],
            instances: vec![
                // The quad twice, side by side and scaled by 2: one material,
                // one light over both.
                instance(0, Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0))),
                instance(
                    0,
                    Mat4::from_scale_rotation_translation(
                        Vec3::splat(2.0),
                        glam::Quat::IDENTITY,
                        Vec3::new(20.0, 0.0, 0.0),
                    ),
                ),
                instance(1, Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0))),
            ],
            topology_diagnostics: Vec::new(),
            texture_pixels: Vec::new(),
            bounds: None,
            implicit: None,
        }
    }

    #[test]
    fn patches_spot_and_closed_bodies_point_like_the_viewer() {
        let scene = scene();
        let patches = patches(&scene);
        // Lines and unlit surfaces never emit; the dim cube is a patch until
        // the threshold excludes it.
        assert_eq!(patches.len(), 5);
        let lights = derive(&patches, 0.6, EmitterLights::default(), 4);
        // Quad: area 4 + 16 = 20, centroid (4·10 + 16·20) / 20 = 18, normal +z.
        let quad = PositionalLight {
            position: [18.0, 0.0, 0.0],
            color: [1.0, 0.5, 0.0],
            intensity: 2.0 * 20.0 * 30.0,
            spot: Some(SpotCone {
                direction: [0.0, 0.0, 1.0],
                angle_degrees: PATCH_CONE_DEGREES,
                penumbra: 1.0,
            }),
        };
        // Cube: area 24, mean normal zero, a point light of L·A/4.
        let cube = PositionalLight {
            position: [0.0, 5.0, 0.0],
            color: [1.0; 3],
            intensity: 24.0 / 4.0 * 30.0,
            spot: None,
        };
        assert_eq!(lights, vec![quad, cube]);
        // Strongest first, then the limit, then `maxLights`.
        assert_eq!(
            derive(&patches, 0.6, EmitterLights::default(), 1),
            vec![quad]
        );
        let one = EmitterLights {
            max_lights: 1,
            ..EmitterLights::default()
        };
        assert_eq!(derive(&patches, 0.6, one, 4), vec![quad]);
        // A lower threshold admits the dim cube; a directionality above the
        // quad's turns it into a point light.
        assert_eq!(derive(&patches, 0.5, EmitterLights::default(), 4).len(), 3);
        let closed = EmitterLights {
            patch_directionality: 1.5,
            ..EmitterLights::default()
        };
        // At directionality 0 every source with a mean normal is a spot; the
        // closed cube, with none, stays a point light.
        let open = EmitterLights {
            patch_directionality: 0.0,
            ..EmitterLights::default()
        };
        assert_eq!(derive(&patches, 0.6, open, 4), vec![quad, cube]);
        let quad_point = derive(&patches, 0.6, closed, 4)[0];
        assert_eq!(quad_point.spot, None);
        assert_eq!(quad_point.intensity, 2.0 * 20.0 / 4.0 * 30.0);
        // Hidden primitives give no light; degenerate triangles add no area.
        assert_eq!(
            derive(&patches[..0], 0.6, EmitterLights::default(), 4),
            Vec::new()
        );
        assert_eq!(
            world_sums(Mat4::IDENTITY, &[0.0; 9], &[0, 1, 2]),
            (0.0, Vec3::ZERO, Vec3::ZERO)
        );
        let mut flat = patches[0];
        flat.area = 0.0;
        assert_eq!(
            derive([&flat], 0.6, EmitterLights::default(), 4),
            Vec::new()
        );
    }
}
