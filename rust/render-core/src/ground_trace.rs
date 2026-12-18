//! The ground shadow of an implicit surface, as the Tau viewer's
//! `field-ground-trace.ts` makes it: a surface has no triangles, and its box is
//! only a bound, so it is sampled along vertical lines through a grid of floor
//! cells over the box's footprint, once from above and once from below, with
//! the picture's own march. The spans close into a heightfield solid
//! ([`crate::ground::heightfield_caster`]) that the ground bakes as it bakes
//! a mesh.
//!
//! Each pass draws the box's far faces with an orthographic camera along the
//! floor's up axis, one pixel per cell; a fragment marches its vertical ray
//! (`nr_fs_implicit_ground`) and writes the hit's world position.

use glam::{DVec3, Mat4};

use crate::glb;
use crate::ground::{Basis, Caster, Heightfield};

/// The trace targets' format: a world position and a hit flag per cell.
pub(crate) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
/// Cells along each side of the footprint: the viewer's `fieldGroundResolution`.
pub(crate) const RESOLUTION: u32 = 64;
/// Bytes of one readback row: 16 bytes a cell, a multiple of 256.
pub(crate) const ROW_BYTES: u32 = RESOLUTION * 16;

fn dot(left: [f64; 3], right: [f64; 3]) -> f64 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

/// The floor grid a surface's box spans, in world units along its basis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Grid {
    pub(crate) basis: Basis,
    low: [f64; 3],
    high: [f64; 3],
    step: [f64; 2],
    /// Where the rays start and end, a little outside the box along `up`.
    top_level: f64,
    bottom_level: f64,
}

impl Grid {
    /// The grid over the implicit surface's box of `scene`, or `None` when
    /// the scene is no implicit surface or its footprint has no area.
    pub(crate) fn of(scene: &glb::Scene, basis: Basis) -> Option<Self> {
        scene.implicit.as_ref()?;
        let instance = scene.instances.first()?;
        let primitive = scene.meshes.get(instance.mesh_index)?.primitives.first()?;
        let model = instance.model.as_dmat4();
        let mut low = [f64::INFINITY; 3];
        let mut high = [f64::NEG_INFINITY; 3];
        for point in primitive.positions.as_chunks::<3>().0 {
            let world = model
                .transform_point3(DVec3::from(point.map(f64::from)))
                .to_array();
            for (axis, direction) in [basis.across, basis.along, basis.up]
                .into_iter()
                .enumerate()
            {
                let level = dot(world, direction);
                low[axis] = low[axis].min(level);
                high[axis] = high[axis].max(level);
            }
        }
        let columns = f64::from(RESOLUTION);
        let step = [(high[0] - low[0]) / columns, (high[1] - low[1]) / columns];
        if !(step[0] > 0.0 && step[1] > 0.0 && step[0].is_finite() && step[1].is_finite()) {
            return None;
        }
        // The rays start a little outside the bounds; the march clips them to
        // the bounds before `sdf` is called.
        let pad = 0.01 * (high[2] - low[2]) + 1e-6 * step[0].hypot(step[1]);
        Some(Self {
            basis,
            low,
            high,
            step,
            top_level: high[2] + pad,
            bottom_level: low[2] - pad,
        })
    }

    /// The view and view-projection of one pass: looking down `up` from
    /// above the box (`downward`), or up it from below. Each pixel's centre
    /// is one cell's centre, and the far plane lies past the box.
    pub(crate) fn camera(&self, downward: bool) -> (Mat4, Mat4) {
        let Basis { across, along, up } = self.basis;
        let [across, along, up] = [across, along, up].map(DVec3::from);
        let center = [
            (self.low[0] + self.high[0]) / 2.0,
            (self.low[1] + self.high[1]) / 2.0,
        ];
        let (level, direction) = if downward {
            (self.top_level, -up)
        } else {
            (self.bottom_level, up)
        };
        let eye = across * center[0] + along * center[1] + up * level;
        let view = glam::dcamera::rh::view::look_to_mat4(eye, direction, along);
        let half = [
            (self.high[0] - self.low[0]) / 2.0,
            (self.high[1] - self.low[1]) / 2.0,
        ];
        let projection = glam::dcamera::rh::proj::directx::orthographic(
            -half[0],
            half[0],
            -half[1],
            half[1],
            0.0,
            self.top_level - self.bottom_level,
        );
        (view.as_mat4(), (projection * view).as_mat4())
    }

    /// Close the two passes' hits into the surface's caster, as the viewer
    /// reads its trace back: a cell only one ray found (a grazing silhouette)
    /// is a span of no height; `None` when no square of four cells is solid.
    pub(crate) fn caster(&self, above: &[[f32; 4]], below: &[[f32; 4]]) -> Option<Caster> {
        let columns = RESOLUTION as usize;
        let origin = [
            self.low[0] + self.step[0] / 2.0,
            self.low[1] + self.step[1] / 2.0,
        ];
        let mut tops = vec![f32::NAN; columns * columns];
        let mut bottoms = vec![f32::NAN; columns * columns];
        let place = |hits: &[[f32; 4]], heights: &mut [f32]| {
            for hit in hits.iter().filter(|hit| hit[3] > 0.5) {
                let world = [hit[0], hit[1], hit[2]].map(f64::from);
                // A ray runs along `up` through its cell's centre, so the hit
                // names its cell whichever way the pass's pixels run.
                let cell = |axis: usize, direction: [f64; 3]| {
                    let index = ((dot(world, direction) - origin[axis]) / self.step[axis]).round();
                    (index >= 0.0 && index < columns as f64).then_some(index as usize)
                };
                if let (Some(column), Some(row)) =
                    (cell(0, self.basis.across), cell(1, self.basis.along))
                {
                    heights[row * columns + column] = dot(world, self.basis.up) as f32;
                }
            }
        };
        place(above, &mut tops);
        place(below, &mut bottoms);
        let mut top = vec![f32::NAN; columns * columns];
        let mut bottom = vec![f32::NAN; columns * columns];
        for cell in 0..columns * columns {
            let (is_top, is_bottom) = (!tops[cell].is_nan(), !bottoms[cell].is_nan());
            if !is_top && !is_bottom {
                continue;
            }
            let cell_top = if is_top { tops[cell] } else { bottoms[cell] };
            top[cell] = cell_top;
            bottom[cell] = if is_bottom {
                bottoms[cell].min(cell_top)
            } else {
                cell_top
            };
        }
        let caster = crate::ground::heightfield_caster(&Heightfield {
            basis: &self.basis,
            origin,
            step: self.step,
            columns,
            rows: columns,
            top: &top,
            bottom: &bottom,
        });
        (caster.triangles() > 0).then_some(caster)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z_up() -> Basis {
        Basis {
            across: [1.0, 0.0, 0.0],
            along: [0.0, 1.0, 0.0],
            up: [0.0, 0.0, 1.0],
        }
    }

    fn grid() -> Grid {
        Grid {
            basis: z_up(),
            low: [-1.0, -1.0, 0.0],
            high: [1.0, 1.0, 2.0],
            step: [2.0 / 64.0, 2.0 / 64.0],
            top_level: 2.02,
            bottom_level: -0.02,
        }
    }

    #[test]
    fn a_box_with_no_footprint_has_no_grid() {
        let mut scene = crate::implicit::ImplicitSurface::parse_scene(
            br#"{"implicit":{"wgsl":"fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }","bounds":{"min":[-1,-1,-1],"max":[1,1,1]}}}"#,
        )
        .expect("valid");
        assert!(Grid::of(&scene, z_up()).is_some());
        scene.instances[0].model = Mat4::from_scale(glam::Vec3::new(0.0, 1.0, 1.0));
        assert!(Grid::of(&scene, z_up()).is_none());
    }

    #[test]
    fn each_pixel_centre_is_a_cell_centre_in_both_passes() {
        let grid = grid();
        for downward in [true, false] {
            let (_, view_projection) = grid.camera(downward);
            // Cell (0, 0)'s centre at mid height lands on a pixel centre, in
            // front of the camera.
            let step = 2.0 / 64.0;
            let clip = view_projection.project_point3(glam::Vec3::new(
                -1.0 + step / 2.0,
                -1.0 + step / 2.0,
                1.0,
            ));
            let pixel = ((clip.x + 1.0) * 32.0, (1.0 - clip.y) * 32.0);
            assert!((pixel.0 - pixel.0.floor() - 0.5).abs() < 1e-3, "{pixel:?}");
            assert!((pixel.1 - pixel.1.floor() - 0.5).abs() < 1e-3, "{pixel:?}");
            assert!(clip.z > 0.0 && clip.z < 1.0, "{clip}");
        }
    }

    #[test]
    fn a_disc_of_hits_closes_into_a_round_solid_on_its_spans() {
        let grid = grid();
        let step = 2.0 / 64.0;
        let mut above = Vec::new();
        let mut below = Vec::new();
        for row in 0..64 {
            for column in 0..64 {
                let x = -1.0 + step * (f64::from(column) + 0.5);
                let y = -1.0 + step * (f64::from(row) + 0.5);
                let inside = x * x + y * y < 0.25;
                // A grazing ring only the top-down rays find.
                let rim = !inside && x * x + y * y < 0.3;
                let hit = |z: f64, found: bool| {
                    [x as f32, y as f32, z as f32, f32::from(u8::from(found))]
                };
                above.push(hit(1.5, inside || rim));
                below.push(hit(0.5, inside));
            }
        }
        let caster = grid.caster(&above, &below).expect("caster");
        let (min, max) = caster.bounds();
        assert!((min[2] - 0.5).abs() < 1e-6 && (max[2] - 1.5).abs() < 1e-6);
        // Round: no vertex outside the rim, unlike the box's square, and the
        // rim is a span of no height at the top.
        for point in caster.positions.as_chunks::<3>().0 {
            let radius = f64::from(point[0]).hypot(f64::from(point[1]));
            assert!(radius < 0.3_f64.sqrt(), "{radius}");
            if radius > 0.5 {
                assert_eq!(point[2], 1.5);
            }
        }
        assert!(max[0] > 0.5 && min[0] < -0.5);
        // Every miss is no caster.
        let empty: Vec<[f32; 4]> = above
            .iter()
            .map(|hit| [hit[0], hit[1], hit[2], 0.0])
            .collect();
        assert!(grid.caster(&empty, &empty).is_none());
    }
}
