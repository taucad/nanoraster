//! The Tau viewer's ground (`packages/viewer/src/graphics/three/ground`): the
//! floor rule, the soft shadow's light samples and the caster proxy, on the
//! CPU. Everything is a function of the visible surfaces' bounds, never of the
//! camera, so one bake serves every view of a request that shares a visible
//! set. The constants are the viewer's profile values at its `full` tier;
//! `ground_golden.json` holds this port to the viewer's golden frames.

use crate::{GroundOptions, RenderOptions, glb};

type Vector = [f64; 3];

fn dot(left: Vector, right: Vector) -> f64 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn smoothstep(edge0: f64, edge1: f64, value: f64) -> f64 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `ground.cone`: the light cone's half angle is
/// `atan(FOOTPRINT_FACTOR × F / height)` within these degrees.
const CONE_FOOTPRINT_FACTOR: f64 = 0.9;
const CONE_MIN_DEGREES: f64 = 12.0;
const CONE_MAX_DEGREES: f64 = 32.0;
/// `ground.samples`: Fibonacci spiral over the cone.
pub(crate) const SAMPLES: usize = 64;
const SAMPLE_PHASE: f64 = 0.37;
const GOLDEN_ANGLE: f64 = 2.39996;
/// `ground.cutBelowFloor`: a sample's fragments this far below the floor (× D) are dropped.
pub(crate) const CUT_BELOW_FLOOR: f64 = 1e-4;
/// `ground.area`.
const AREA_MARGIN: f64 = 0.3;
const AREA_MAX_HALF: f64 = 6.0;
const BLUR_FACTOR: f64 = 0.6;
const BLUR_MIN: f64 = 0.003;
const BLUR_MAX: f64 = 0.012;
const LIFT_FACTOR: f64 = 1.5;
const LIFT_FLOOR: f64 = 0.25;
/// `ground.contact`.
const CONTACT_SIDE: f64 = 3.6;
pub(crate) const CONTACT_NEAR_OFFSET: f64 = 0.004;
pub(crate) const CONTACT_RANGE: f64 = 0.064;
const CONTACT_BLUR: f64 = 0.012;
const CONTACT_FADE_LIFT: f64 = 0.06;
/// The caster proxy: triangles above which it is simplified.
pub(crate) const CASTER_TRIANGLE_BUDGET: usize = 16_000;
/// Cells across the caster's diagonal for the first clustering pass; each
/// pass over budget coarsens by `CLUSTER_COARSENING`.
const CLUSTER_CELLS: usize = 160;
const CLUSTER_COARSENING: f64 = 0.7;
const CLUSTER_MINIMUM_CELLS: usize = 8;

/// A right-handed floor basis, `across × along = up`, in glTF world axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Basis {
    pub(crate) across: Vector,
    pub(crate) along: Vector,
    pub(crate) up: Vector,
}

impl Basis {
    /// The viewer's basis for a caller world: its `groundBasis` for the
    /// caller's up axis, with `along` reversed for a negative up so the
    /// basis stays right-handed.
    pub(crate) fn of(ground: &GroundOptions) -> Self {
        let [across, along, up] = ground.basis.map(|axis| axis.map(f64::from));
        Self { across, along, up }
    }
}

/// One part on its floor, in world units: the viewer's `GroundFrame`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    /// The floor's level along `up`.
    pub(crate) floor: f64,
    /// Footprint centre along (`across`, `along`).
    pub(crate) center: [f64; 2],
    pub(crate) half_extents: [f64; 2],
    /// Bounding-box diagonal `D` and footprint half-diagonal `F`.
    pub(crate) diagonal: f64,
    pub(crate) footprint: f64,
    pub(crate) height: f64,
    pub(crate) lift: f64,
    pub(crate) cone_degrees: f64,
    pub(crate) area_side: f64,
    pub(crate) contact_side: f64,
    pub(crate) blur_step: f64,
    pub(crate) area_fade: f64,
    pub(crate) contact_fade: f64,
}

impl Frame {
    /// The contact seam draws only while it shows.
    pub(crate) fn has_contact(&self) -> bool {
        self.contact_fade > 0.01
    }

    /// The contact blur's two steps, as a fraction of its quad side.
    pub(crate) fn contact_steps() -> [f64; 2] {
        let half = CONTACT_BLUR / 2.0;
        [half, half * 0.4]
    }

    /// The floor point under the footprint's centre.
    pub(crate) fn center_point(&self, basis: &Basis) -> Vector {
        std::array::from_fn(|axis| {
            basis.across[axis] * self.center[0]
                + basis.along[axis] * self.center[1]
                + basis.up[axis] * self.floor
        })
    }
}

/// The cone half angle for a footprint and height, in degrees.
fn cone_degrees(footprint: f64, size_up: f64) -> f64 {
    (CONE_FOOTPRINT_FACTOR * footprint / size_up.max(1e-3))
        .atan()
        .to_degrees()
        .clamp(CONE_MIN_DEGREES, CONE_MAX_DEGREES)
}

/// The viewer's `resolveGroundFrame` at the `full` tier, with the world
/// origin as the floor's reference level.
pub(crate) fn resolve_frame(
    bounds: ([f64; 3], [f64; 3]),
    basis: &Basis,
    grounded: f64,
    floating: f64,
) -> Option<Frame> {
    let mut low = [f64::INFINITY; 3];
    let mut high = [f64::NEG_INFINITY; 3];
    for corner in 0..8 {
        let point = [
            if corner % 2 == 1 {
                bounds.1[0]
            } else {
                bounds.0[0]
            },
            if (corner / 2) % 2 == 1 {
                bounds.1[1]
            } else {
                bounds.0[1]
            },
            if corner >= 4 {
                bounds.1[2]
            } else {
                bounds.0[2]
            },
        ];
        let projected = [
            dot(point, basis.across),
            dot(point, basis.along),
            dot(point, basis.up),
        ];
        for axis in 0..3 {
            low[axis] = low[axis].min(projected[axis]);
            high[axis] = high[axis].max(projected[axis]);
        }
    }
    let size = [high[0] - low[0], high[1] - low[1], high[2] - low[2]];
    if !size.iter().all(|value| value.is_finite() && *value >= 0.0) {
        return None;
    }
    let diagonal = (size[0] * size[0] + size[1] * size[1] + size[2] * size[2]).sqrt();
    let footprint = size[0].hypot(size[1]) / 2.0;
    if diagonal <= 0.0 || footprint <= 0.0 {
        return None;
    }
    let origin_level = 0.0;
    let bottom = low[2] - origin_level;
    let rests_on_origin =
        bottom.abs() <= grounded * diagonal || (bottom > 0.0 && bottom <= floating * diagonal);
    let floor = if rests_on_origin {
        origin_level
    } else {
        low[2]
    };
    let height = (high[2] - floor).max(1e-3);
    let lift = (low[2] - floor).max(0.0);
    let cone = cone_degrees(footprint, size[2]);
    let tan_cone = cone.to_radians().tan();
    let area_side = 2.0
        * (footprint + height * tan_cone + AREA_MARGIN * footprint).min(AREA_MAX_HALF * footprint);
    let blur_step =
        (BLUR_FACTOR * (high[2] - floor).max(0.0) * tan_cone / (SAMPLES as f64).sqrt() / area_side)
            .clamp(BLUR_MIN, BLUR_MAX);
    Some(Frame {
        floor,
        center: [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0],
        half_extents: [size[0] / 2.0, size[1] / 2.0],
        diagonal,
        footprint,
        height,
        lift,
        cone_degrees: cone,
        area_side,
        contact_side: CONTACT_SIDE * footprint,
        blur_step,
        area_fade: if lift > 0.0 {
            LIFT_FLOOR.max(1.0 / (1.0 + LIFT_FACTOR * lift / footprint))
        } else {
            1.0
        },
        contact_fade: 1.0 - smoothstep(0.0, CONTACT_FADE_LIFT * diagonal, lift),
    })
}

/// The bake's light samples: each sample's shear (the light direction's
/// offset across the floor per unit of height) and its depth layer, which
/// lets a texel count each sample once however many faces cover it. The
/// viewer's `groundSamples`, in `f64` stored as `f32`.
pub(crate) fn samples(count: usize, cone_degrees: f64) -> Vec<[f32; 3]> {
    let cos_cone = cone_degrees.to_radians().cos();
    (0..count)
        .map(|index| {
            let t = (index as f64 + 0.5) / count as f64;
            let cz = 1.0 - t * (1.0 - cos_cone);
            let sz = (1.0 - cz * cz).sqrt();
            let angle = SAMPLE_PHASE + index as f64 * GOLDEN_ANGLE;
            [
                (-sz * angle.sin() / cz) as f32,
                (sz * angle.cos() / cz) as f32,
                (1.0 - (index + 1) as f64 / (count + 1) as f64) as f32,
            ]
        })
        .collect()
}

/// The fade of the floor with camera elevation above it, from the sine of
/// that elevation: 0 below `-fade` degrees, 1 above `+fade`.
pub(crate) fn elevation_fade(sine: f64, fade_degrees: f64) -> f64 {
    let degrees = sine.clamp(-1.0, 1.0).asin().to_degrees();
    smoothstep(-fade_degrees, fade_degrees, degrees)
}

/// Merged world-space caster triangles.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Caster {
    pub(crate) positions: Vec<f32>,
    pub(crate) indices: Vec<u32>,
}

impl Caster {
    pub(crate) fn triangles(&self) -> usize {
        self.indices.len() / 3
    }

    /// The bounds of every vertex, as the viewer measures its caster.
    pub(crate) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for point in self.positions.as_chunks::<3>().0.iter() {
            for axis in 0..3 {
                min[axis] = min[axis].min(f64::from(point[axis]));
                max[axis] = max[axis].max(f64::from(point[axis]));
            }
        }
        (min, max)
    }
}

/// Every visible surface that casts, merged into one world-space caster, as
/// the viewer's `collectGroundCasters` and `mergeGroundCasters` do: glTF
/// `BLEND` surfaces below half opacity cast nothing, and mirrored transforms
/// keep their outward winding. An implicit surface's box is only a bound: the
/// surface casts `field`, its traced heightfield ([`heightfield_caster`]), or
/// nothing while it has none.
pub(crate) fn merge(scene: &glb::Scene, options: &RenderOptions, field: Option<&Caster>) -> Caster {
    let mut caster = Caster::default();
    if !options.surfaces {
        return caster;
    }
    for instance in &scene.instances {
        let mesh = &scene.meshes[instance.mesh_index];
        let flip = instance.model.determinant() < 0.0;
        let model = instance.model.as_dmat4();
        for primitive in &mesh.primitives {
            let material = &primitive.material;
            if primitive.mode != glb::MODE_TRIANGLES
                || (material.alpha_mode == 2.0 && material.base_color[3] < 0.5)
                || !crate::render::primitive_selected(
                    options,
                    instance.source_node_index,
                    mesh.source_index,
                    primitive.source_index,
                )
            {
                continue;
            }
            if scene.implicit.is_some() {
                if let Some(field) = field {
                    caster.positions.extend_from_slice(&field.positions);
                    caster.indices.extend_from_slice(&field.indices);
                }
                continue;
            }
            let offset = (caster.positions.len() / 3) as u32;
            for point in primitive.positions.as_chunks::<3>().0.iter() {
                let world = model.transform_point3(glam::DVec3::new(
                    f64::from(point[0]),
                    f64::from(point[1]),
                    f64::from(point[2]),
                ));
                caster
                    .positions
                    .extend([world.x as f32, world.y as f32, world.z as f32]);
            }
            for triangle in primitive.indices.as_chunks::<3>().0.iter() {
                let (b, c) = if flip {
                    (triangle[2], triangle[1])
                } else {
                    (triangle[1], triangle[2])
                };
                caster
                    .indices
                    .extend([offset + triangle[0], offset + b, offset + c]);
            }
        }
    }
    caster
}

/// A solid sampled as one span per floor cell (the viewer's
/// `GroundHeightfield`): the heights along `up` of its highest and lowest
/// surface over the cell's centre, `NaN` where the cell's vertical line misses
/// it. Cell `(column, row)` is at index `row * columns + column`, its centre at
/// `origin + column × step[0] across + row × step[1] along`.
pub(crate) struct Heightfield<'a> {
    pub(crate) basis: &'a Basis,
    pub(crate) origin: [f64; 2],
    pub(crate) step: [f64; 2],
    pub(crate) columns: usize,
    pub(crate) rows: usize,
    pub(crate) top: &'a [f32],
    pub(crate) bottom: &'a [f32],
}

/// Close a heightfield into a caster, as the viewer's `createHeightfieldCaster`
/// does: its top and bottom surfaces over every square of four solid cell
/// centres, and a wall between them along the outline, all wound outward. A
/// shadow is the projection of a solid's boundary, so the closed spans cast
/// the solid's shadow, up to an overhang that a span fills in and half a cell
/// along the outline.
pub(crate) fn heightfield_caster(field: &Heightfield<'_>) -> Caster {
    let Heightfield {
        basis,
        origin,
        step,
        columns,
        rows,
        top,
        bottom,
    } = *field;
    let solid = |column: isize, row: isize| {
        column >= 0
            && row >= 0
            && (column as usize) < columns
            && (row as usize) < rows
            && !top[row as usize * columns + column as usize].is_nan()
    };
    let square = |column: isize, row: isize| {
        solid(column, row)
            && solid(column + 1, row)
            && solid(column, row + 1)
            && solid(column + 1, row + 1)
    };
    let mut caster = Caster::default();
    let mut vertex_of = vec![u32::MAX; columns * rows];
    let mut push = |column: usize, row: usize, level: f32| {
        let across = origin[0] + column as f64 * step[0];
        let along = origin[1] + row as f64 * step[1];
        for axis in 0..3 {
            caster.positions.push(
                (basis.across[axis] * across
                    + basis.along[axis] * along
                    + basis.up[axis] * f64::from(level)) as f32,
            );
        }
    };
    // Each solid cell is two vertices: its top at 2k and its bottom at 2k + 1.
    let mut count = 0u32;
    for row in 0..rows {
        for column in 0..columns {
            let cell = row * columns + column;
            if top[cell].is_nan() {
                continue;
            }
            vertex_of[cell] = count;
            count += 1;
            push(column, row, top[cell]);
            push(column, row, bottom[cell]);
        }
    }
    let top_of =
        |column: isize, row: isize| 2 * vertex_of[row as usize * columns + column as usize];
    // The square's corners counter-clockwise seen from above
    // (`across` × `along` = `up`), each edge with the square across it.
    const CORNERS: [(isize, isize); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];
    const NEIGHBOURS: [(isize, isize); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    for row in 0..rows.saturating_sub(1) as isize {
        for column in 0..columns.saturating_sub(1) as isize {
            if !square(column, row) {
                continue;
            }
            let [a, b, c, d] = CORNERS.map(|(x, y)| top_of(column + x, row + y));
            caster.indices.extend([a, b, c, a, c, d]);
            caster
                .indices
                .extend([a + 1, c + 1, b + 1, a + 1, d + 1, c + 1]);
            for (edge, (x, y)) in NEIGHBOURS.into_iter().enumerate() {
                if square(column + x, row + y) {
                    continue;
                }
                // A wall down the outline edge from one corner to the next,
                // its outside on the right going round.
                let (from_x, from_y) = CORNERS[edge];
                let (to_x, to_y) = CORNERS[(edge + 1) % 4];
                let from = top_of(column + from_x, row + from_y);
                let to = top_of(column + to_x, row + to_y);
                caster
                    .indices
                    .extend([from, from + 1, to + 1, from, to + 1, to]);
            }
        }
    }
    caster
}

/// Cluster the caster's vertices on a grid of `cells` cells of side `cell`,
/// each cluster drawn at its first vertex; vertices in the floor `band` keep
/// their own position, and triangles that collapse are dropped. Clusters are
/// numbered by first appearance, as the viewer's map inserts them.
fn cluster(caster: &Caster, band: &[bool], min: [f64; 3], cell: f64, cells: usize) -> Caster {
    let span = (cells + 1) as i64;
    let keys: Vec<i64> = caster
        .positions
        .as_chunks::<3>()
        .0
        .iter()
        .zip(band)
        .enumerate()
        .map(|(vertex, (point, locked))| {
            if *locked {
                return -1 - vertex as i64;
            }
            let index = |axis: usize| ((f64::from(point[axis]) - min[axis]) / cell).floor() as i64;
            index(0) + span * (index(1) + span * index(2))
        })
        .collect();
    // First vertex of each key, without a hash map: sort vertices by key, then
    // by index, so each run starts at its first vertex.
    let mut order: Vec<u32> = (0..keys.len() as u32).collect();
    order.sort_unstable_by_key(|&vertex| (keys[vertex as usize], vertex));
    let mut first = vec![0u32; keys.len()];
    let mut run_start = 0;
    for position in 0..order.len() {
        if keys[order[position] as usize] != keys[order[run_start] as usize] {
            run_start = position;
        }
        first[order[position] as usize] = order[run_start];
    }
    let mut cluster_of = vec![u32::MAX; keys.len()];
    let mut positions = Vec::new();
    for vertex in 0..keys.len() {
        let leader = first[vertex] as usize;
        if cluster_of[leader] == u32::MAX {
            cluster_of[leader] = (positions.len() / 3) as u32;
            positions.extend_from_slice(&caster.positions[leader * 3..leader * 3 + 3]);
        }
        cluster_of[vertex] = cluster_of[leader];
    }
    let mut indices = Vec::new();
    for triangle in caster.indices.as_chunks::<3>().0.iter() {
        let [a, b, c] = [0, 1, 2].map(|corner| cluster_of[triangle[corner] as usize]);
        if a != b && b != c && a != c {
            indices.extend([a, b, c]);
        }
    }
    Caster { positions, indices }
}

/// The viewer's `simplifyGroundCaster`: a caster over the triangle budget is
/// clustered on a coarsening grid until it fits, keeping vertices within
/// `lock_band` of the floor exact; past the coarsest grid it gives the band
/// up rather than bake an unbounded caster.
pub(crate) fn simplify(caster: Caster, basis: &Basis, floor: f64, lock_band: f64) -> Caster {
    if caster.triangles() <= CASTER_TRIANGLE_BUDGET {
        return caster;
    }
    let (min, max) = caster.bounds();
    let diagonal =
        ((max[0] - min[0]).powi(2) + (max[1] - min[1]).powi(2) + (max[2] - min[2]).powi(2)).sqrt();
    let band: Vec<bool> = caster
        .positions
        .as_chunks::<3>()
        .0
        .iter()
        .map(|point| {
            dot(
                [
                    f64::from(point[0]),
                    f64::from(point[1]),
                    f64::from(point[2]),
                ],
                basis.up,
            ) - floor
                <= lock_band
        })
        .collect();
    let mut cells = CLUSTER_CELLS;
    while cells >= CLUSTER_MINIMUM_CELLS {
        let simplified = cluster(&caster, &band, min, diagonal / cells as f64, cells);
        if simplified.triangles() <= CASTER_TRIANGLE_BUDGET {
            return simplified;
        }
        cells = (cells as f64 * CLUSTER_COARSENING).floor() as usize;
    }
    cluster(
        &caster,
        &vec![false; band.len()],
        min,
        diagonal / CLUSTER_MINIMUM_CELLS as f64,
        CLUSTER_MINIMUM_CELLS,
    )
}

/// One visible set's ground: its caster proxy and frame, ready to bake.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GroundBake {
    /// Unique per prepared bake, so a renderer re-bakes only for a new one.
    pub(crate) id: u64,
    pub(crate) visible: Option<Vec<crate::PrimitiveRef>>,
    pub(crate) surfaces: bool,
    pub(crate) caster: Caster,
    pub(crate) frame: Frame,
    pub(crate) basis: Basis,
}

static NEXT_BAKE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Prepare the ground of one view's visible set, or `None` when nothing casts.
pub(crate) fn prepare(
    scene: &glb::Scene,
    options: &RenderOptions,
    field: Option<&Caster>,
) -> Option<GroundBake> {
    let ground = options.ground.as_ref()?;
    let basis = Basis::of(ground);
    let merged = merge(scene, options, field);
    if merged.triangles() == 0 {
        return None;
    }
    let frame = resolve_frame(
        merged.bounds(),
        &basis,
        f64::from(ground.grounded),
        f64::from(ground.floating),
    )?;
    let lock_band = 4.0 * CUT_BELOW_FLOOR * frame.diagonal;
    Some(GroundBake {
        id: NEXT_BAKE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        visible: options.visible_primitives.clone(),
        surfaces: options.surfaces,
        caster: simplify(merged, &basis, frame.floor, lock_band),
        frame,
        basis,
    })
}

/// The grounds of a plan: one per distinct visible set among its views.
#[derive(Default)]
pub(crate) struct GroundPlan {
    bakes: Vec<Option<GroundBake>>,
}

impl GroundPlan {
    pub(crate) fn new<'a>(
        scene: &glb::Scene,
        views: impl IntoIterator<Item = &'a RenderOptions>,
    ) -> Self {
        Self::with_field(scene, views, None)
    }

    /// [`Self::new`] for a scene whose implicit surface casts `field`.
    pub(crate) fn with_field<'a>(
        scene: &glb::Scene,
        views: impl IntoIterator<Item = &'a RenderOptions>,
        field: Option<&Caster>,
    ) -> Self {
        let mut plan = Self::default();
        for options in views {
            if options.ground.is_some() && plan.find(options).is_none() {
                plan.bakes.push(prepare(scene, options, field).or_else(|| {
                    // Nothing casts: remember the set, so it is not merged again.
                    Some(GroundBake {
                        id: u64::MAX,
                        visible: options.visible_primitives.clone(),
                        surfaces: options.surfaces,
                        caster: Caster::default(),
                        frame: resolve_frame(
                            ([0.0; 3], [1.0; 3]),
                            &Basis::of(options.ground.as_ref().expect("ground")),
                            0.0,
                            0.0,
                        )
                        .expect("unit frame"),
                        basis: Basis::of(options.ground.as_ref().expect("ground")),
                    })
                }));
            }
        }
        plan
    }

    /// The ground of a view's visible set, if it has one and anything casts.
    pub(crate) fn find(&self, options: &RenderOptions) -> Option<&GroundBake> {
        self.bakes.iter().flatten().find(|bake| {
            bake.visible == options.visible_primitives && bake.surfaces == options.surfaces
        })
    }

    /// [`Self::find`], without the placeholder of a set where nothing casts.
    pub(crate) fn bake(&self, options: &RenderOptions) -> Option<&GroundBake> {
        self.find(options).filter(|bake| bake.id != u64::MAX)
    }
}

/// Floats of the ground's part of the `SceneOutput` uniform.
pub(crate) const COMPOSITE_FLOATS: usize =
    crate::scene_output::UNIFORM_FLOATS - crate::scene_output::GRADIENT_FLOATS;

/// The floor composite's uniform for one view of `bake`, or `None` while the
/// camera's elevation fades the floor out. `lights` are the view's point and
/// spot lights in world space, which pool on the floor when `ground.pool` is on.
pub(crate) fn composite_uniform(
    bake: &GroundBake,
    ground: &GroundOptions,
    camera: &crate::render::CameraState,
    orthographic: bool,
    lights: &[crate::PositionalLight],
) -> Option<[f32; COMPOSITE_FLOATS]> {
    let frame = &bake.frame;
    let basis = &bake.basis;
    let eye = camera.view.inverse().w_axis.truncate().as_dvec3();
    let up = glam::DVec3::from(basis.up);
    let center = glam::DVec3::from(frame.center_point(basis));
    // The camera's elevation above the floor at the shadow's centre; an
    // orthographic camera looks along its own axis wherever it stands.
    let sine = if orthographic {
        -camera.forward.as_dvec3().dot(up)
    } else {
        let to_camera = eye - center;
        let length = to_camera.length();
        if length > 0.0 {
            to_camera.dot(up) / length
        } else {
            1.0
        }
    };
    let fade = elevation_fade(sine, f64::from(ground.horizon_fade));
    if fade <= 0.001 {
        return None;
    }
    let light = ground.light.unwrap_or_default();
    let sigma = f64::from(light.falloff)
        * frame
            .footprint
            .max(f64::from(light.min_falloff) * frame.diagonal);
    let light_half =
        frame.half_extents[0].max(frame.half_extents[1]) + f64::from(light.extent) * sigma;
    let color = ground.color;
    let shadow_opacity = ground.shadow.map_or(0.0, |shadow| {
        f64::from(shadow.opacity * color[3]) * frame.area_fade * fade
    });
    let contact_opacity = ground
        .contact
        .filter(|_| frame.has_contact())
        .map_or(0.0, |contact| {
            f64::from(contact.opacity * color[3]) * frame.contact_fade * fade
        });
    let (light_color, light_opacity) = ground.light.map_or(([1.0; 3], 0.0), |light| {
        (
            [light.color[0], light.color[1], light.color[2]],
            f64::from(light.opacity * light.color[3]) * fade,
        )
    });
    let pool = ground.pool.unwrap_or_default();
    let pool_lights = if ground.pool.is_some() {
        &lights[..lights.len().min(crate::scene_output::POOL_LIGHTS)]
    } else {
        &[]
    };
    let mut data = [0f32; COMPOSITE_FLOATS];
    data[..16].copy_from_slice(&(camera.projection * camera.view).inverse().to_cols_array());
    let vectors: [[f64; 4]; 9] = [
        [eye.x, eye.y, eye.z, 0.0],
        [
            basis.across[0],
            basis.across[1],
            basis.across[2],
            frame.center[0],
        ],
        [
            basis.along[0],
            basis.along[1],
            basis.along[2],
            frame.center[1],
        ],
        [basis.up[0], basis.up[1], basis.up[2], frame.floor],
        [
            frame.area_side,
            frame.contact_side,
            (frame.area_side / 2.0)
                .max(frame.contact_side / 2.0)
                .max(light_half),
            frame.diagonal,
        ],
        [
            frame.half_extents[0],
            frame.half_extents[1],
            sigma,
            f64::from(pool.extent) * frame.diagonal,
        ],
        [
            f64::from(color[0]),
            f64::from(color[1]),
            f64::from(color[2]),
            shadow_opacity,
        ],
        [
            f64::from(light_color[0]),
            f64::from(light_color[1]),
            f64::from(light_color[2]),
            light_opacity,
        ],
        [
            ground.shadow.map_or(1.0, |shadow| f64::from(shadow.gamma)),
            contact_opacity,
            f64::from(pool.exposure),
            f64::from(pool.strength) * fade,
        ],
    ];
    for (index, vector) in vectors.iter().enumerate() {
        for (slot, value) in vector.iter().enumerate() {
            data[16 + index * 4 + slot] = *value as f32;
        }
    }
    data[19] = f32::from_bits(pool_lights.len() as u32);
    let lights_base = 16 + 4 * 9;
    let stride = 4 * crate::scene_output::POOL_LIGHTS;
    for (index, light) in pool_lights.iter().enumerate() {
        let spot = light.spot.map_or(([0.0; 3], 0.0), |cone| {
            (
                glam::Vec3::from(cone.direction)
                    .normalize_or_zero()
                    .to_array(),
                1.0,
            )
        });
        let base = lights_base + index * 4;
        data[base..base + 4].copy_from_slice(&[
            light.position[0],
            light.position[1],
            light.position[2],
            spot.1,
        ]);
        data[base + stride..base + stride + 3]
            .copy_from_slice(&light.color.map(|channel| channel * light.intensity));
        data[base + 2 * stride..base + 2 * stride + 3].copy_from_slice(&spot.0);
    }
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z_UP: Basis = Basis {
        across: [1.0, 0.0, 0.0],
        along: [0.0, 1.0, 0.0],
        up: [0.0, 0.0, 1.0],
    };

    fn golden() -> serde_json::Value {
        serde_json::from_str(include_str!("ground_golden.json")).expect("golden")
    }

    fn number(value: &serde_json::Value) -> f64 {
        value.as_f64().expect("number")
    }

    #[test]
    fn frames_and_samples_match_the_viewers_golden_fixture() {
        for (name, case) in golden()["cases"].as_object().expect("cases") {
            let footprint = number(&case["F"]);
            // The fixture's parts stand on the floor, centred on the origin.
            let along = ((2.0 * footprint).powi(2) - footprint.powi(2)).sqrt();
            let bounds = (
                [-footprint / 2.0, -along / 2.0, 0.0],
                [footprint / 2.0, along / 2.0, number(&case["sizeZ"])],
            );
            let frame = resolve_frame(bounds, &Z_UP, 0.002, 0.5).expect("frame");
            assert!(
                (frame.cone_degrees - number(&case["coneDeg"])).abs() < 5e-5,
                "{name}"
            );
            assert!(
                (frame.area_side - number(&case["side"])).abs() < 5e-4,
                "{name}"
            );
            assert!((frame.diagonal - number(&case["D"])).abs() < 1e-9, "{name}");
            assert_eq!(
                (frame.floor, frame.area_fade, frame.contact_fade),
                (0.0, 1.0, 1.0)
            );
            let count = number(&case["n"]) as usize;
            if count == SAMPLES {
                // The `coarse` tier's 48 samples blur by their own count.
                assert!(
                    (frame.blur_step - number(&case["blurStep"])).abs() < 5e-7,
                    "{name}"
                );
            }
            let samples = samples(count, frame.cone_degrees);
            for (index, sample) in samples.iter().enumerate() {
                let shear = &case["shear"][index];
                for (axis, value) in [
                    number(&shear[0]),
                    number(&shear[1]),
                    number(&case["layer"][index]),
                ]
                .into_iter()
                .enumerate()
                {
                    assert!(
                        (f64::from(sample[axis]) - value).abs() < 5e-6,
                        "{name} {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_floor_rule_lifts_fades_and_rejects_empty_bounds() {
        let unit = |low: f64, high: f64| ([0.0, 0.0, low], [1.0, 1.0, high]);
        // Within `floating` diagonals of the origin: the origin is the floor.
        let near = resolve_frame(unit(0.3, 1.3), &Z_UP, 0.002, 0.5).expect("near");
        assert_eq!(near.floor, 0.0);
        assert!((near.lift - 0.3).abs() < 1e-12);
        assert!(near.area_fade < 1.0 && near.area_fade >= LIFT_FLOOR);
        assert!(!near.has_contact());
        // Far above it: the part's own lowest point.
        let far = resolve_frame(unit(10.0, 11.0), &Z_UP, 0.002, 0.5).expect("far");
        assert_eq!((far.floor, far.lift, far.area_fade), (10.0, 0.0, 1.0));
        // Sinking below the origin: its own lowest point too.
        assert_eq!(
            resolve_frame(unit(-5.0, -4.0), &Z_UP, 0.002, 0.5)
                .expect("below")
                .floor,
            -5.0
        );
        assert!(resolve_frame(([0.0; 3], [0.0, 0.0, 1.0]), &Z_UP, 0.002, 0.5).is_none());
        assert!(resolve_frame(([f64::NAN; 3], [1.0; 3]), &Z_UP, 0.002, 0.5).is_none());
        assert!(resolve_frame(([f64::NEG_INFINITY; 3], [1.0; 3]), &Z_UP, 0.002, 0.5).is_none());
        assert_eq!(near.center_point(&Z_UP), [0.5, 0.5, 0.0]);
        assert_eq!(Frame::contact_steps(), [0.006, 0.0024000000000000002]);
    }

    #[test]
    fn the_elevation_fade_runs_across_the_horizon() {
        assert_eq!(elevation_fade(1.0, 4.0), 1.0);
        assert_eq!(elevation_fade(-1.0, 4.0), 0.0);
        assert!((elevation_fade(0.0, 4.0) - 0.5).abs() < 1e-12);
        assert_eq!(elevation_fade(2.0, 4.0), 1.0);
    }

    /// A wavy sheet of `cells × cells` quads over 0..10 in x and y, its first
    /// row on the floor.
    fn sheet(cells: u32) -> Caster {
        let mut caster = Caster::default();
        for j in 0..=cells {
            for i in 0..=cells {
                let (x, y) = (
                    i as f32 * 10.0 / cells as f32,
                    j as f32 * 10.0 / cells as f32,
                );
                let z = if j == 0 {
                    0.0
                } else {
                    1.0 + (x * 3.0).sin() * 0.2 + y * 0.1
                };
                caster.positions.extend([x, y, z]);
            }
        }
        let row = cells + 1;
        for j in 0..cells {
            for i in 0..cells {
                let corner = j * row + i;
                caster.indices.extend([
                    corner,
                    corner + 1,
                    corner + row + 1,
                    corner,
                    corner + row + 1,
                    corner + row,
                ]);
            }
        }
        caster
    }

    #[test]
    fn large_casters_simplify_within_budget_keeping_the_floor_band() {
        let small = sheet(20);
        assert_eq!(simplify(small.clone(), &Z_UP, 0.0, 0.01), small);
        let large = sheet(200);
        assert_eq!(large.triangles(), 80_000);
        let simplified = simplify(large.clone(), &Z_UP, 0.0, 0.01);
        let count = simplified.triangles();
        assert!((4_000..=CASTER_TRIANGLE_BUDGET).contains(&count), "{count}");
        let (low, high) = simplified.bounds();
        let (source_low, source_high) = large.bounds();
        for axis in 0..3 {
            assert!(
                (low[axis] - source_low[axis]).abs() < 1.5
                    && (high[axis] - source_high[axis]).abs() < 1.5
            );
        }
        let floor_vertices = simplified
            .positions
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|point| point[2] == 0.0)
            .count();
        assert_eq!(floor_vertices, 201, "every floor vertex is kept exactly");
        // No band to keep: the coarsest grid still bounds the caster.
        let banded = simplify(large, &Z_UP, 0.0, 100.0);
        assert!(banded.triangles() <= CASTER_TRIANGLE_BUDGET);
    }
}
