//! GLB → image transcoder core: parses kernel-written GLB scenes and renders
//! them with wgpu (metallic-roughness surfaces + line edges) into RGBA/PNG
//! bytes, with no surface/canvas — works headless on native
//! (Metal/Vulkan/DX12) and in the browser via WebGPU.
//!
//! Architecture: state crosses the boundary as handles, work crosses as plans.
//! [`Renderer`] keeps the GPU device, shader, and pipeline/target caches alive
//! across calls; the free functions are one-shot sugar (create → render →
//! destroy) with unchanged signatures.

#[cfg(feature = "bench")]
mod bench;
mod bloom;
mod capture_overlay;
mod driver;
mod emitter_lights;
mod encode;
mod glb;
mod ground;
mod ground_bake;
mod ground_trace;
mod implicit;
mod lighting;
mod material;
mod options;
mod render;
mod scene_output;
mod section;
mod texture;

use glb::parse_glb;

#[cfg(feature = "bench")]
pub use bench::{bench_encodes, bench_fixture_encodes, bench_multi_view, codec_conformance};
pub use encode::{ImageFormat, encode, encode_jpeg, encode_png, encode_rgba_webp, encode_webp};
pub use options::{
    CameraRequest, CreateRendererRequest, LightRequest, LightingRequest, LightingRigRequest,
    RenderImagesRequest, RenderRequest, RenderView, WorldRequest,
};
pub use render::{Rendered, Renderer};

/// Camera projection used for the encoded image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Projection {
    #[default]
    Perspective,
    Orthographic,
}

/// Resolved projection values. Fit framing leaves orthographic span to the
/// bounds solver and always carries zoom 1; fixed framing carries every value
/// needed to construct the requested frustum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CameraProjection {
    Perspective {
        vertical_field_of_view_deg: f32,
        zoom: f32,
    },
    Orthographic {
        vertical_span: Option<f32>,
        zoom: f32,
    },
}

impl CameraProjection {
    #[must_use]
    pub fn kind(self) -> Projection {
        match self {
            Self::Perspective { .. } => Projection::Perspective,
            Self::Orthographic { .. } => Projection::Orthographic,
        }
    }
}

/// Explicit positive clipping distances for a fixed camera. The renderer
/// tightens unused range outside the subject bounds to preserve depth precision.
/// Once referenced geometry reaches the camera plane (a camera inside the
/// subject), `near` is used as given: a triangle crossing that plane can lie
/// nearer than every vertex, so no nearer bound can be derived from vertices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipPlanes {
    pub near: f32,
    pub far: f32,
}

/// Resolved camera framing in glTF world coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderCamera {
    Fit {
        /// Direction from bounds centre toward the camera, normalized.
        direction: [f32; 3],
        /// Camera screen-up direction, normalized.
        up: [f32; 3],
        /// Corner-fit zoom padding (0.9 = 10% margin).
        padding_factor: f32,
        projection: CameraProjection,
    },
    Fixed {
        position: [f32; 3],
        target: [f32; 3],
        /// Camera screen-up direction, normalized.
        up: [f32; 3],
        projection: CameraProjection,
        clipping: Option<ClipPlanes>,
    },
}

impl RenderCamera {
    #[must_use]
    pub fn projection(&self) -> CameraProjection {
        match self {
            Self::Fit { projection, .. } | Self::Fixed { projection, .. } => *projection,
        }
    }

    #[must_use]
    pub fn projection_kind(&self) -> Projection {
        self.projection().kind()
    }

    #[must_use]
    pub fn is_fit(&self) -> bool {
        matches!(self, Self::Fit { .. })
    }
}

impl Default for RenderCamera {
    fn default() -> Self {
        Self::Fit {
            direction: [0.612_372_46, 0.5, 0.612_372_46],
            up: [0.0, 1.0, 0.0],
            padding_factor: 0.9,
            projection: CameraProjection::Perspective {
                vertical_field_of_view_deg: 45.0,
                zoom: 1.0,
            },
        }
    }
}

/// Frame a rig's light directions are authored in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LightingSpace {
    /// Camera-relative, so every view of a batch is lit identically.
    #[default]
    View,
    /// glTF world coordinates, rotated into view space
    /// per view — the light stays fixed to the model while views orbit it.
    World,
}

/// One directional light. `direction` points *from the surface toward the
/// light* — the vector the shader dots with the normal. The CPU normalises it
/// during the frame-uniform write, so any finite non-zero vector is accepted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedLight {
    pub direction: [f32; 3],
    pub color: [f32; 3],
}

/// A point or spot light: three.js's `PointLight` or `SpotLight` with decay 2
/// and no cutoff distance, so its irradiance is `color × intensity / d²` (the
/// squared distance held at 0.01 or more, as three does), in scene units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionalLight {
    /// Position in the frame of [`ResolvedLighting::space`]; derived lights are
    /// always glTF world space.
    pub position: [f32; 3],
    /// Linear colour; multiplied by `intensity`.
    pub color: [f32; 3],
    /// Luminous intensity, three's physical convention (candela).
    pub intensity: f32,
    /// The cone of a spot light; `None` for a point light.
    pub spot: Option<SpotCone>,
}

/// A spot light's cone: three's `SpotLight` `angle` and `penumbra`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotCone {
    /// Direction the cone points, from the light; normalized on use, never zero.
    pub direction: [f32; 3],
    /// Half angle of the cone, in degrees, up to 90.
    pub angle_degrees: f32,
    /// Fraction of the cone, from its edge inward, over which light fades in.
    pub penumbra: f32,
}

/// Most point and spot lights one view draws: explicit lights first, then
/// derived ones.
pub const MAX_POSITIONAL_LIGHTS: usize = 4;

/// Lights derived from light sources, as the Tau viewer adds them: one per
/// source material, at the area-weighted centroid of its visible triangles.
/// A patch (its mean normal at least `patch_directionality` of its area) is a
/// spot of `peak × area × gain` aimed along that normal, with a 88.2° half angle
/// and full penumbra; a closed body is a point light of `peak × area / 4 ×
/// gain`. The colour is the emission over its peak channel. The strongest
/// `max_lights` are kept. Defaults are the viewer's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmitterLights {
    pub gain: f32,
    pub max_lights: u32,
    pub patch_directionality: f32,
}

impl Default for EmitterLights {
    fn default() -> Self {
        Self {
            gain: 30.0,
            max_lights: 4,
            patch_directionality: 0.35,
        }
    }
}

/// A camera-relative directional key, placed like the Tau viewer's headlamp:
/// the light sits `right_offset` scene radii to the camera's right and
/// `up_offset` above it, aimed two radii ahead of the camera. Only its
/// direction matters, so it is `(right_offset, up_offset, 2)` in view space
/// whatever the scene's size, distance or projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Headlamp {
    /// Linear radiance of the white light.
    pub intensity: f32,
    pub right_offset: f32,
    pub up_offset: f32,
}

impl Headlamp {
    /// The Tau viewer's `headlampBaseIntensity` and `defaultHeadlampConfig`.
    pub const VIEWER: Self = Self {
        intensity: 1.5,
        right_offset: 2.0,
        up_offset: 2.0,
    };

    /// View-space direction from the surface toward the light (unnormalised).
    #[must_use]
    pub fn direction(&self) -> [f32; 3] {
        [self.right_offset, self.up_offset, 2.0]
    }
}

/// One card of an analytic environment: a flat, rounded rectangle on the
/// environment sphere, facing its centre. Angles are degrees; directions are
/// view space (x right, y up, z toward the viewer), so the environment turns
/// with the camera, as the viewer's does. The fields and their meaning are the
/// Tau viewer's `ViewerEnvironmentCard`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvironmentCard {
    /// Direction of the card's centre; normalized on use, never zero.
    pub direction: [f32; 3],
    /// Width and height subtended on the plane tangent at the centre
    /// (gnomonic): half extents are `tan(size / 2)`.
    pub size: [f32; 2],
    /// Linear radiance added over the surround and any overlapping card.
    pub radiance: f32,
    /// Corner radius as a fraction of the smaller half extent.
    pub roundness: f32,
    /// Soft edge width inside the outline, at the card centre's scale.
    pub feather_degrees: f32,
    /// Counter-clockwise turn about the direction, seen from the subject.
    pub roll_degrees: f32,
}

/// Radiance away from the cards, graded by elevation with a smoothstep from
/// the horizon to the zenith above and to the nadir below.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EnvironmentSurround {
    pub zenith: f32,
    pub horizon: f32,
    pub nadir: f32,
}

/// An environment described as a radiance function of direction: a surround
/// plus additive cards. An omitted surround is black.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnalyticEnvironment {
    pub surround: EnvironmentSurround,
    pub cards: Vec<EnvironmentCard>,
}

/// Environment radiance: Three.js's neutral room (`RoomEnvironment`), or an
/// analytic environment prefiltered at run time.
#[derive(Debug, Clone, PartialEq)]
pub enum EnvironmentSource {
    Room,
    Analytic(AnalyticEnvironment),
}

/// A validated lighting rig, uploaded verbatim into the `Frame` uniform.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedLighting {
    /// Directional lights beside the headlamp; together at most [`MAX_LIGHTS`].
    pub lights: Vec<ResolvedLight>,
    /// Point and spot lights; at most [`MAX_POSITIONAL_LIGHTS`].
    pub positional: Vec<PositionalLight>,
    /// Camera-relative key light; `None` when switched off.
    pub headlamp: Option<Headlamp>,
    /// Flat multiplier on the diffuse colour.
    pub ambient: f32,
    /// Whether the environment contributes (specular *and* diffuse).
    pub environment: bool,
    /// Environment radiance source, prefiltered like Three.js's PMREM.
    pub environment_source: EnvironmentSource,
    /// Multiplier on environment radiance (Three's `environmentIntensity`).
    pub environment_intensity: f32,
    pub space: LightingSpace,
    /// Linear multiplier applied before tone mapping.
    pub exposure: f32,
}

/// The viewer's dark-scheme ambient irradiance, `0.1 × 1.15`, as the Lambert
/// multiplier `fs_mesh` applies to the diffuse colour.
const VIEWER_AMBIENT: f32 = 0.1 * 1.15 / std::f32::consts::PI;

/// Uniform-array capacity for the headlamp and [`ResolvedLighting::lights`].
pub const MAX_LIGHTS: usize = 8;

/// Most cards one analytic environment may carry.
pub const MAX_ENVIRONMENT_CARDS: usize = 16;

/// Source glTF primitive instance selected for presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PrimitiveRef {
    pub node_index: usize,
    pub mesh_index: usize,
    pub primitive_index: usize,
}

/// One normalized world-space retained-half-space plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SectionPlane {
    pub point: [f32; 3],
    pub normal: [f32; 3],
}

/// Resolved section presentation shared by every view in a plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Sections {
    pub planes: Vec<SectionPlane>,
    pub clip_surfaces: bool,
    pub clip_lines: bool,
}

/// Optional screen-space ambient occlusion for opaque surfaces: three.js r184
/// GTAO with XeGTAO's smooth distance falloff, as the Tau viewer patches it, and
/// the viewer's denoise and guided upsample. Every default is the
/// viewer's value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmbientOcclusion {
    /// Sampling radius in output pixels; `None` is 1% of the image diagonal, at least 4.
    pub radius_pixels: Option<f32>,
    /// Visibility exponent; zero skips the AO passes.
    pub intensity: f32,
    /// GTAONode `distanceFallOff`.
    pub distance_falloff: f32,
    /// Where a horizon sample stops counting, by its 3D distance from the pixel,
    /// as a multiple of the world radius (the viewer's `falloffEndRatio`).
    pub falloff_end_ratio: f32,
    /// Fraction of the falloff end over which a sample's weight falls from 1 to 0.
    pub falloff_range: f32,
    /// Denoise and upsample plane-distance tolerance as a fraction of the world radius.
    pub denoise_depth_tolerance: f32,
    /// GTAONode `samples`, split into slices and steps by [`gtao_slices_and_steps`].
    pub samples: u32,
    /// Estimate and denoise resolution as a fraction of the output size.
    pub resolution_scale: f32,
}

impl Default for AmbientOcclusion {
    fn default() -> Self {
        Self {
            radius_pixels: None,
            intensity: 0.75,
            distance_falloff: 0.5,
            falloff_end_ratio: 22.0,
            falloff_range: 0.8,
            denoise_depth_tolerance: 0.1,
            samples: 16,
            resolution_scale: 0.5,
        }
    }
}

/// GTAONode's sample split: 3 slices below 30 samples, otherwise 5, and
/// `(samples + slices - 1) / slices` steps. The step count stays fractional as
/// GTAONode's float uniform keeps it: the march takes its integer part, while
/// step spacing divides by the fraction itself.
#[must_use]
pub fn gtao_slices_and_steps(samples: u32) -> (f32, f32) {
    let slices: f32 = if samples < 30 { 3.0 } else { 5.0 };
    (slices, (samples as f32 + slices - 1.0) / slices)
}

/// The estimate target extent: GTAONode's `Math.round(resolutionScale * size)`
/// per axis, at least one texel.
#[must_use]
pub fn ao_extent(width: u32, height: u32, resolution_scale: f32) -> (u32, u32) {
    let scaled =
        |size: u32| ((f64::from(resolution_scale) * f64::from(size) + 0.5).floor() as u32).max(1);
    (scaled(width), scaled(height))
}

/// Display transform from scene radiance to output colour: three.js r184's
/// WebGPU tone-mapping operators, as the Tau viewer applies them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToneMapping {
    /// Khronos PBR Neutral (`NeutralToneMapping`).
    #[default]
    Neutral,
    /// ACES Filmic (`ACESFilmicToneMapping`, three's TSL fit).
    Aces,
    /// Exposure, then clamp to `[0, 1]` (`LinearToneMapping`).
    Linear,
    /// Radiance unchanged, ignoring exposure (`NoToneMapping`).
    None,
}

/// Selective bloom of light sources: a port of three.js r184's `BloomNode`
/// (luminosity high pass, five-level separable Gaussian chain, weighted
/// composite) over the light sources' emission alone, screen-blended over the
/// finished frame as the Tau viewer adds its glow. Defaults are the viewer's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bloom {
    /// `BloomNode` strength.
    pub strength: f32,
    /// `BloomNode` radius: how far the five blur levels' weights lean toward the widest.
    pub radius: f32,
}

impl Default for Bloom {
    fn default() -> Self {
        Self {
            strength: 0.8,
            radius: 0.4,
        }
    }
}

/// A linear gradient behind the whole image, as CSS `linear-gradient` draws
/// it and the Tau viewer draws its backdrop: interpolated in sRGB with
/// premultiplied alpha, then dithered by up to half an 8-bit step.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundGradient {
    /// Direction of the gradient line in degrees, as CSS measures it: 180 runs
    /// top to bottom.
    pub angle: f32,
    /// Two to [`MAX_GRADIENT_STOPS`] stops: sRGB straight-alpha `[r, g, b, a]`
    /// and an offset from 0 to 1, offsets ascending.
    pub stops: Vec<([f32; 4], f32)>,
}

impl BackgroundGradient {
    /// Whether every stop is opaque, so the image is too.
    #[must_use]
    pub fn is_opaque(&self) -> bool {
        self.stops.iter().all(|(color, _)| color[3] >= 1.0)
    }
}

/// The Tau viewer's grounded floor under the visible surfaces: a soft area
/// shadow baked per visible set and reused by consecutive views that share it,
/// a contact seam, a floor light, ground occlusion on the model, and an optional pool of light from point and spot
/// lights. Defaults are the viewer's dark colour scheme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundOptions {
    /// The floor's `across`, `along` and `up` axes in glTF world coordinates,
    /// right-handed. Requests resolve it from `world.up`.
    pub basis: [[f32; 3]; 3],
    /// A part whose lowest point is within this many diagonals of the world
    /// origin's level stands on it.
    pub grounded: f32,
    /// A part lifted up to this many diagonals above the origin's level still
    /// takes that level as its floor; higher, its own lowest point.
    pub floating: f32,
    /// Shadow and seam colour, sRGB straight-alpha; alpha scales both.
    pub color: [f32; 4],
    pub shadow: Option<GroundShadow>,
    pub contact: Option<GroundContact>,
    pub light: Option<GroundLight>,
    pub occlusion: Option<GroundOcclusion>,
    pub pool: Option<GroundPool>,
    /// The floor fades out over this many degrees of camera elevation either
    /// side of the floor plane.
    pub horizon_fade: f32,
}

impl Default for GroundOptions {
    fn default() -> Self {
        Self {
            basis: [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            grounded: 0.002,
            floating: 0.5,
            color: [0.0, 0.0, 0.0, 1.0],
            shadow: Some(GroundShadow::default()),
            contact: Some(GroundContact::default()),
            light: Some(GroundLight::default()),
            occlusion: Some(GroundOcclusion::default()),
            pool: None,
            horizon_fade: 4.0,
        }
    }
}

/// The soft area shadow of an overhead area light.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundShadow {
    pub opacity: f32,
    /// Exponent on the shadow's coverage; below 1 darkens its penumbra.
    pub gamma: f32,
}

impl Default for GroundShadow {
    fn default() -> Self {
        Self {
            opacity: 0.9,
            gamma: 0.75,
        }
    }
}

/// The contact seam where the part meets the floor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundContact {
    pub opacity: f32,
}

impl Default for GroundContact {
    fn default() -> Self {
        Self { opacity: 0.95 }
    }
}

/// A glow on the floor around the footprint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundLight {
    /// sRGB straight-alpha; alpha scales the opacity.
    pub color: [f32; 4],
    pub opacity: f32,
    /// Gaussian width in footprint half-diagonals.
    pub falloff: f32,
    /// The width's floor, in diagonals.
    pub min_falloff: f32,
    /// How many widths the floor reaches past the footprint.
    pub extent: f32,
}

impl Default for GroundLight {
    fn default() -> Self {
        Self {
            color: [230.0 / 255.0, 234.0 / 255.0, 245.0 / 255.0, 1.0],
            opacity: 0.12,
            falloff: 1.8,
            min_falloff: 0.3,
            extent: 3.3,
        }
    }
}

/// Darkening of the model's own surfaces near the floor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundOcclusion {
    /// Occlusion at the floor for a downward face.
    pub strength: f32,
    /// Falloff height in diagonals.
    pub falloff: f32,
    /// The share an upward face takes.
    pub upward: f32,
}

impl Default for GroundOcclusion {
    fn default() -> Self {
        Self {
            strength: 0.3,
            falloff: 0.05,
            upward: 0.45,
        }
    }
}

/// Light from point and spot lights pooled on the floor:
/// `strength × (1 − exp(−exposure × irradiance))` per channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundPool {
    pub exposure: f32,
    pub strength: f32,
    /// Half side of the pool's square in diagonals.
    pub extent: f32,
}

impl Default for GroundPool {
    fn default() -> Self {
        Self {
            exposure: 0.25,
            strength: 0.35,
            extent: 1.2,
        }
    }
}

/// Most stops a background gradient takes.
pub const MAX_GRADIENT_STOPS: usize = 8;

/// The Tau viewer's light-source threshold: a material is a light source when
/// the peak channel of its emissive colour times its emissive strength reaches it.
pub const DEFAULT_EMITTER_THRESHOLD: f32 = 0.6;

/// Maximum number of simultaneous retained-half-space planes. Eight, so an
/// axis-aligned box crop (six faces) still has two planes spare; the limit is
/// the `Frame` uniform's plane array, not the shader's clipping arithmetic.
pub const MAX_SECTION_PLANES: usize = 8;

impl ResolvedLighting {
    /// The studio preset — the one definition of the built-in rig. `fs_mesh`
    /// carries no lighting literals of its own; it reads these through the
    /// uniform. Matches the Tau viewer's default dark-scheme lighting: the
    /// headlamp, ambient `0.1` times the dark-scheme boost `1.15` converted
    /// to a Lambert multiplier, and the neutral room at intensity 1.
    #[must_use]
    pub fn studio() -> Self {
        Self {
            lights: Vec::new(),
            positional: Vec::new(),
            headlamp: Some(Headlamp::VIEWER),
            ambient: VIEWER_AMBIENT,
            environment: true,
            environment_source: EnvironmentSource::Room,
            environment_intensity: 1.0,
            space: LightingSpace::View,
            exposure: 1.0,
        }
    }

    /// The headlamp then the rig's lights, each as a view-space direction
    /// (unnormalised) and linear colour, ready for the `Frame` uniform.
    pub(crate) fn view_lights(
        &self,
        world_to_view: impl Fn([f32; 3]) -> [f32; 3],
    ) -> Vec<([f32; 3], [f32; 3])> {
        let to_view = |direction| match self.space {
            LightingSpace::View => direction,
            LightingSpace::World => world_to_view(direction),
        };
        self.headlamp
            .map(|headlamp| (headlamp.direction(), [headlamp.intensity; 3]))
            .into_iter()
            .chain(
                self.lights
                    .iter()
                    .map(|light| (to_view(light.direction), light.color)),
            )
            .take(MAX_LIGHTS)
            .collect()
    }
}

impl Default for ResolvedLighting {
    fn default() -> Self {
        Self::studio()
    }
}

/// Rendering options.
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub width: u32,
    pub height: u32,
    /// Fitted or fixed camera state.
    pub camera: RenderCamera,
    /// Edge line width in output pixels.
    pub line_width: f32,
    /// Whether triangle primitives are drawn.
    pub surfaces: bool,
    /// Whether authored line primitives are drawn.
    pub lines: bool,
    /// Exact source primitive instances to draw; `None` means all.
    pub visible_primitives: Option<Vec<PrimitiveRef>>,
    /// Optional section presentation.
    pub sections: Option<Sections>,
    /// Background clear color as sRGB straight-alpha `[r, g, b, a]` in 0..=1;
    /// `None` renders on transparent. An opaque one lies behind the surfaces
    /// in linear light before anti-aliasing and the edges, as the Tau viewer
    /// draws its backdrop; a translucent one takes the image blended onto it
    /// in sRGB, as a browser shows a transparent image. JPEG output requires
    /// an opaque one. [`Self::background_gradient`] replaces it.
    pub background: Option<[f32; 4]>,
    /// A gradient background in place of [`Self::background`].
    pub background_gradient: Option<BackgroundGradient>,
    /// Line colour as sRGB straight-alpha `[r, g, b, a]` in 0..=1, replacing
    /// every authored line material's colour; `None` keeps the authored colours.
    pub line_color: Option<[f32; 4]>,
    /// Optional authored view label. Its presence is the switch: a label is
    /// stamped top-left whenever one is set.
    pub label: Option<String>,
    /// Whether to stamp the bottom-right XYZ orientation indicator.
    pub axes: bool,
    /// Whether to stamp the bottom-left scale bar. Perspective labels identify
    /// the subject-center plane with `@ center`; orthographic scale is
    /// depth-invariant.
    pub scale_bar: bool,
    /// Direct lights, ambient, environment and exposure. Defaults to
    /// [`ResolvedLighting::studio`].
    pub lighting: ResolvedLighting,
    /// Screen-space contact shadows; enabled by default. `None` disables AO
    /// and its estimator pass.
    pub ao: Option<AmbientOcclusion>,
    /// Display transform; defaults to Khronos PBR Neutral.
    pub tone_mapping: ToneMapping,
    /// Light-source threshold on a material's peak emissive channel times its
    /// emissive strength; defaults to [`DEFAULT_EMITTER_THRESHOLD`]. AO keeps
    /// the emitted share of a light source's pixels, and only light sources bloom.
    pub emitter_threshold: f32,
    /// Selective bloom of light sources; `None` draws none.
    pub bloom: Option<Bloom>,
    /// Point and spot lights derived from light sources; `None` derives none.
    pub emitter_lights: Option<EmitterLights>,
    /// Caller +X/+Y/+Z basis vectors expressed in glTF world coordinates.
    pub world_axes: [[f32; 3]; 3],
    /// The grounded floor; `None` draws none.
    pub ground: Option<GroundOptions>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: 768,
            height: 432,
            camera: RenderCamera::default(),
            line_width: 3.0,
            surfaces: true,
            lines: true,
            visible_primitives: None,
            sections: None,
            background: None,
            background_gradient: None,
            line_color: None,
            label: None,
            axes: false,
            scale_bar: false,
            lighting: ResolvedLighting::studio(),
            ao: Some(AmbientOcclusion::default()),
            tone_mapping: ToneMapping::Neutral,
            emitter_threshold: DEFAULT_EMITTER_THRESHOLD,
            bloom: None,
            emitter_lights: None,
            world_axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            ground: None,
        }
    }
}

/// Failure taxonomy — the string prefixes are the stable contract surfaced to
/// the TS façade (`adapter-unavailable`, `device-lost`, `driver-unsupported`,
/// `gpu`, `parse`, `encode`).
#[derive(Debug)]
pub enum RenderError {
    Parse(String),
    AdapterUnavailable(String),
    /// The host's Vulkan driver is known to fault mid-render on this
    /// architecture. Deterministic on that host, so never a retry case.
    DriverUnsupported(String),
    Gpu(String),
    Encode(String),
    /// The caller's implicit-surface WGSL does not compile, or names a
    /// parameter the source does not declare. Deterministic for that source.
    Shader(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(m) => write!(f, "parse: {m}"),
            Self::AdapterUnavailable(m) => write!(f, "adapter-unavailable: {m}"),
            Self::DriverUnsupported(m) => write!(f, "driver-unsupported: {m}"),
            Self::Gpu(m) => write!(f, "gpu: {m}"),
            Self::Encode(m) => write!(f, "encode: {m}"),
            Self::Shader(m) => write!(f, "shader: {m}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Host clock supplying monotonic milliseconds. `Sync` because the native plan
/// executor reads stage timings from encode worker threads.
pub type TimingsClock = dyn Fn() -> f64 + Sync;

/// Per-view timings recorded by timed plan calls.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderViewTimings {
    pub id: String,
    /// Milliseconds. GPU render, resolve, and pixel readback for this view.
    pub render: f64,
    /// Milliseconds. Annotation stamping (zero when nothing is stamped).
    pub overlay: f64,
    /// Milliseconds. Image encoding in this view's format.
    pub encode: f64,
}

/// How one source was capped on one section plane. Sources that a plane does
/// not cut are omitted. An uncertified source is never an error: its closed
/// loops are filled and its open chains are outlined.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderSectionSourceTimings {
    /// Index into `sections.planes`.
    pub plane: usize,
    pub node_index: usize,
    pub mesh_index: usize,
    pub primitive_index: usize,
    /// Whether the source certified as closed manifold shells and was capped
    /// exactly; `false` means it was sliced directly.
    pub certified: bool,
    /// Closed cut loops found on this plane (filled).
    pub closed_loops: usize,
    /// Open or branched cut chains found on this plane (outlined, unfilled).
    pub open_chains: usize,
}

/// Batch setup/resource evidence recorded without changing the render path.
/// The resource counters attribute acquisitions to the timed call, so a
/// warm renderer reports zero device requests while the one-shot sugar
/// reports one.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderBatchTimings {
    /// Milliseconds. GLB parse, validation, and world-bounds computation.
    pub parse: f64,
    /// Milliseconds. Renderer acquisition plus all presentation and upload work.
    pub setup: f64,
    /// Milliseconds. Visibility resolution, section cap construction, and cap upload.
    pub cap_build: f64,
    /// Milliseconds. Source triangle and authored-line upload.
    pub upload: f64,
    pub peak_readback_bytes: u64,
    pub glb_parses: u32,
    pub adapter_device_requests: u32,
    pub pipeline_sets: u32,
    pub presentation_builds: u32,
    pub scene_uploads: u32,
    pub target_allocations: u32,
    pub views: Vec<RenderViewTimings>,
    /// Per plane and cut source, in plane then source order.
    pub sections: Vec<RenderSectionSourceTimings>,
}

impl RenderBatchTimings {
    /// Camel-cased JSON for the bindings' wire shape.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("timings fields always serialize")
    }
}

/// Whether anything is stamped over the render. A label's presence is its own
/// switch, so this is the single definition the overlay, the minimum-dimension
/// rule, and the plan executor all read.
pub(crate) fn annotated(options: &RenderOptions) -> bool {
    options.axes || options.scale_bar || options.label.is_some()
}

fn validate_options(options: &RenderOptions) -> Result<(), RenderError> {
    if !(options::MIN_DIMENSION..=options::MAX_DIMENSION).contains(&options.width)
        || !(options::MIN_DIMENSION..=options::MAX_DIMENSION).contains(&options.height)
    {
        return Err(RenderError::Parse(format!(
            "dimensions {}x{} outside {}..={}",
            options.width,
            options.height,
            options::MIN_DIMENSION,
            options::MAX_DIMENSION
        )));
    }
    if annotated(options)
        && (options.width < options::ANNOTATED_MIN_DIMENSION
            || options.height < options::ANNOTATED_MIN_DIMENSION)
    {
        return Err(RenderError::Parse(format!(
            "annotated images must be at least {}x{}",
            options::ANNOTATED_MIN_DIMENSION,
            options::ANNOTATED_MIN_DIMENSION
        )));
    }
    if !options.line_width.is_finite() || !(0.25..=16.0).contains(&options.line_width) {
        return Err(RenderError::Parse(
            "lineWidth must be between 0.25 and 16".into(),
        ));
    }
    options.ao.as_ref().map_or(Ok(()), options::validate_ao)?;
    options
        .background_gradient
        .as_ref()
        .map_or(Ok(()), options::validate_gradient)?;
    options
        .ground
        .as_ref()
        .map_or(Ok(()), options::validate_ground)?;
    options::validate_emission(
        options.emitter_threshold,
        options.bloom.as_ref(),
        options.emitter_lights.as_ref(),
    )?;
    if let Some(primitives) = &options.visible_primitives {
        let mut seen = std::collections::HashSet::with_capacity(primitives.len());
        if let Some(duplicate) = primitives
            .iter()
            .find(|primitive| !seen.insert(**primitive))
        {
            return Err(RenderError::Parse(format!(
                "visiblePrimitives contains duplicate [{}, {}, {}]",
                duplicate.node_index, duplicate.mesh_index, duplicate.primitive_index
            )));
        }
    }
    if let Some(sections) = &options.sections {
        if sections.planes.is_empty() || sections.planes.len() > MAX_SECTION_PLANES {
            return Err(RenderError::Parse(format!(
                "sections.planes must contain between 1 and {MAX_SECTION_PLANES} planes"
            )));
        }
        for (index, plane) in sections.planes.iter().enumerate() {
            let point = glam::Vec3::from(plane.point);
            let normal = glam::Vec3::from(plane.normal);
            if !point.is_finite() || !normal.is_finite() || normal.length() < 1e-6 {
                return Err(RenderError::Parse(format!(
                    "sections.planes[{index}] must contain a finite point and non-zero normal"
                )));
            }
        }
    }
    validate_camera(&options.camera)?;
    Ok(())
}

fn validated_vector(
    value: [f32; 3],
    name: &str,
    allow_zero: bool,
) -> Result<glam::Vec3, RenderError> {
    let vector = glam::Vec3::from(value);
    if !vector.is_finite() || (!allow_zero && vector.length() < 1e-6) {
        return Err(RenderError::Parse(format!(
            "{name} must be a finite non-zero vector"
        )));
    }
    Ok(vector)
}

fn validate_projection(projection: CameraProjection, fixed: bool) -> Result<(), RenderError> {
    match projection {
        CameraProjection::Perspective {
            vertical_field_of_view_deg,
            zoom,
        } => {
            if !vertical_field_of_view_deg.is_finite()
                || !(1.0..=179.0).contains(&vertical_field_of_view_deg)
                || !zoom.is_finite()
                || !(0.01..=100.0).contains(&zoom)
                || (!fixed && zoom != 1.0)
            {
                return Err(RenderError::Parse("invalid perspective projection".into()));
            }
        }
        CameraProjection::Orthographic {
            vertical_span,
            zoom,
        } => {
            if !zoom.is_finite()
                || !(0.01..=100.0).contains(&zoom)
                || (!fixed && (vertical_span.is_some() || zoom != 1.0))
                || (fixed && vertical_span.is_none_or(|span| !span.is_finite() || span <= 0.0))
            {
                return Err(RenderError::Parse("invalid orthographic projection".into()));
            }
        }
    }
    Ok(())
}

fn validate_camera(camera: &RenderCamera) -> Result<(), RenderError> {
    let (direction, up, projection) = match camera {
        RenderCamera::Fit {
            direction,
            up,
            padding_factor,
            projection,
        } => {
            if !padding_factor.is_finite() || !(0.5..=1.0).contains(padding_factor) {
                return Err(RenderError::Parse(
                    "camera margin must be between 0 and 0.5".into(),
                ));
            }
            (
                validated_vector(*direction, "camera direction", false)?,
                validated_vector(*up, "camera up", false)?,
                (*projection, false),
            )
        }
        RenderCamera::Fixed {
            position,
            target,
            up,
            projection,
            clipping,
        } => {
            let position = validated_vector(*position, "camera position", true)?;
            let target = validated_vector(*target, "camera target", true)?;
            let direction = position - target;
            if direction.length() < 1e-6 {
                return Err(RenderError::Parse(
                    "camera position and target must not coincide".into(),
                ));
            }
            if clipping.is_some_and(|planes| {
                !planes.near.is_finite()
                    || !planes.far.is_finite()
                    || planes.near <= 0.0
                    || planes.far <= planes.near
            }) {
                return Err(RenderError::Parse(
                    "camera clipping requires 0 < near < far".into(),
                ));
            }
            (
                direction.normalize(),
                validated_vector(*up, "camera up", false)?,
                (*projection, true),
            )
        }
    };
    if direction.normalize().cross(up.normalize()).length() < 1e-6 {
        return Err(RenderError::Parse(
            "camera direction and up must not be collinear".into(),
        ));
    }
    validate_projection(projection.0, projection.1)
}

pub(crate) fn with_view(error: RenderError, id: &str) -> RenderError {
    if id.is_empty() {
        return error;
    }
    let context = |message: String| format!("view {id:?}: {message}");
    match error {
        RenderError::Parse(message) => RenderError::Parse(context(message)),
        RenderError::AdapterUnavailable(message) => {
            RenderError::AdapterUnavailable(context(message))
        }
        RenderError::DriverUnsupported(message) => RenderError::DriverUnsupported(context(message)),
        RenderError::Gpu(message) => RenderError::Gpu(context(message)),
        RenderError::Encode(message) => RenderError::Encode(context(message)),
        RenderError::Shader(message) => RenderError::Shader(context(message)),
    }
}

pub(crate) fn with_view_result<T>(
    result: Result<T, RenderError>,
    id: &str,
) -> Result<T, RenderError> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => Err(with_view(error, id)),
    }
}

fn clock(now: Option<&TimingsClock>) -> f64 {
    now.map_or(0.0, |clock| clock())
}

/// Apply one view's camera identity and output overrides to the shared options.
fn resolved_view_options(options: &RenderOptions, view: &RenderView) -> RenderOptions {
    let mut view_options = options.clone();
    view_options.camera.clone_from(&view.camera);
    if let Some(primitives) = &view.visible_primitives {
        view_options.visible_primitives = Some(primitives.clone());
    }
    view_options.label.clone_from(&view.label);
    if let Some(width) = view.width {
        view_options.width = width;
    }
    if let Some(height) = view.height {
        view_options.height = height;
    }
    view_options
}

/// Resolve and validate every view into a plan entry (all CPU: no GPU work has
/// happened when this rejects).
fn build_plan(
    scene: &glb::Scene,
    options: &RenderOptions,
    format: ImageFormat,
    views: &[RenderView],
) -> Result<Vec<render::PlanEntry>, RenderError> {
    let mut plan = Vec::with_capacity(views.len());
    let mut positions = None;
    for view in views {
        if options.sections.is_some() && view.visible_primitives.is_some() {
            return Err(RenderError::Parse(format!(
                "views[{}]: per-view visiblePrimitives with sections is unsupported",
                view.id
            )));
        }
        let view_options = resolved_view_options(options, view);
        with_view_result(validate_options(&view_options), &view.id)?;
        with_view_result(
            scene
                .validate_primitive_refs(&view_options)
                .map_err(RenderError::Parse),
            &view.id,
        )?;
        let prepared = with_view_result(
            capture_overlay::prepare_view_with_positions(
                positions.get_or_insert_with(|| glb::UniquePositions::new(scene)),
                &view_options,
            ),
            &view.id,
        )?;
        plan.push(render::PlanEntry {
            id: view.id.clone(),
            format: view.format.unwrap_or(format),
            options: view_options,
            prepared,
        });
    }
    Ok(plan)
}

fn parse_scene(glb: &[u8], options: &RenderOptions) -> Result<glb::Scene, RenderError> {
    if implicit::is_implicit_source(glb) {
        implicit::ImplicitSurface::parse_scene(glb)
    } else if options.sections.is_some() {
        glb::parse_glb_for_sections(glb)
    } else {
        parse_glb(glb)
    }
    .map_err(RenderError::Parse)
}

/// Upload the parsed scene and run the plan on a ready renderer, assembling
/// the timings from the executor's stages and the renderer's counter deltas.
async fn run_plan(
    renderer: &mut Renderer,
    counters_start: render::Counters,
    parsed: glb::Scene,
    plan: Vec<render::PlanEntry>,
    now: Option<&TimingsClock>,
    parse: f64,
    setup_started: f64,
) -> Result<(Vec<Vec<u8>>, Option<RenderBatchTimings>), RenderError> {
    let mut scene = render::Scene::new(parsed);
    let cap_started = clock(now);
    let mut presentation = renderer.prepare_presentation(&scene.parsed, &plan[0].options)?;
    // Every view's visible set brings its own ground.
    if plan.len() > 1 {
        presentation.ground =
            ground::GroundPlan::new(&scene.parsed, plan.iter().map(|entry| &entry.options));
    }
    let cap_build = clock(now) - cap_started;
    if let Some(surface) = scene.parsed.implicit.clone() {
        renderer.prepare_implicit(&surface).await?;
        let views: Vec<&RenderOptions> = plan.iter().map(|entry| &entry.options).collect();
        if let Some(field) = renderer
            .trace_field_ground(&surface, &scene.parsed, &views)
            .await?
        {
            presentation.ground =
                ground::GroundPlan::with_field(&scene.parsed, views, Some(&field));
        }
    }
    let upload_started = clock(now);
    let buffers = renderer.ensure_uploaded(&mut scene)?;
    let upload = clock(now) - upload_started;
    let setup = clock(now) - setup_started;
    let (images, view_stages) = renderer
        .execute_plan(buffers, &presentation, &plan, now)
        .await?;
    let timings = now.map(|_| {
        let delta = renderer.counters().since(counters_start);
        RenderBatchTimings {
            parse,
            setup,
            cap_build,
            upload,
            peak_readback_bytes: plan
                .iter()
                .map(|entry| u64::from(entry.options.width) * u64::from(entry.options.height) * 4)
                .max()
                .unwrap_or(0),
            glb_parses: 1,
            adapter_device_requests: delta.device_requests,
            pipeline_sets: delta.pipeline_sets,
            presentation_builds: delta.presentation_builds,
            scene_uploads: delta.scene_uploads,
            target_allocations: delta.target_allocations,
            views: plan
                .iter()
                .zip(view_stages)
                .map(|(entry, stages)| RenderViewTimings {
                    id: entry.id.clone(),
                    render: stages.render,
                    overlay: stages.overlay,
                    encode: stages.encode,
                })
                .collect(),
            sections: presentation
                .sections
                .iter()
                .map(|report| RenderSectionSourceTimings {
                    plane: report.plane,
                    node_index: report.source.node_index,
                    mesh_index: report.source.mesh_index,
                    primitive_index: report.source.primitive_index,
                    certified: report.certified,
                    closed_loops: report.closed_loops,
                    open_chains: report.open_chains,
                })
                .collect(),
        }
    });
    Ok((images, timings))
}

/// One-shot sugar: create a renderer, run the plan, destroy the device. This
/// is the core's own one-shot contract, which the bindings' free functions
/// inherit — not the `nanoraster` package's, whose one-shot functions route
/// through one shared [`Renderer`] instead.
async fn render_once(
    glb: &[u8],
    options: &RenderOptions,
    format: ImageFormat,
    views: &[RenderView],
    now: Option<&TimingsClock>,
) -> Result<(Vec<Vec<u8>>, Option<RenderBatchTimings>), RenderError> {
    validate_options(options)?;
    if views.is_empty() {
        return Err(RenderError::Parse(
            "views must contain at least one view".into(),
        ));
    }
    let parse_started = clock(now);
    let scene = parse_scene(glb, options)?;
    let parse = clock(now) - parse_started;
    let setup_started = clock(now);
    let plan = build_plan(&scene, options, format, views)?;
    let mut renderer = Renderer::new(wgpu::PowerPreference::HighPerformance).await?;
    let result = run_plan(
        &mut renderer,
        render::Counters::default(),
        scene,
        plan,
        now,
        parse,
        setup_started,
    )
    .await;
    // Release the device now instead of waiting for GC/drop (wasm especially).
    renderer.destroy();
    result
}

impl Renderer {
    /// Binding constructor: parse the `createRenderer` request JSON (currently
    /// `powerPreference`) and bring up the device.
    pub async fn from_request(options_json: Option<&str>) -> Result<Self, RenderError> {
        let power = CreateRendererRequest::from_json(options_json)?.resolve()?;
        Self::new(power).await
    }

    /// Render ordered identified views on this renderer's warm device, parsing
    /// and uploading the GLB once. The whole plan executes in one crossing.
    pub async fn render_images(
        &mut self,
        glb: &[u8],
        options: &RenderOptions,
        format: ImageFormat,
        views: &[RenderView],
        now: Option<&TimingsClock>,
    ) -> Result<(Vec<Vec<u8>>, Option<RenderBatchTimings>), RenderError> {
        validate_options(options)?;
        if views.is_empty() {
            return Err(RenderError::Parse(
                "views must contain at least one view".into(),
            ));
        }
        let counters_start = self.counters();
        self.recover_if_lost().await?;
        let parse_started = clock(now);
        let scene = parse_scene(glb, options)?;
        let parse = clock(now) - parse_started;
        let setup_started = clock(now);
        let plan = build_plan(&scene, options, format, views)?;
        run_plan(self, counters_start, scene, plan, now, parse, setup_started).await
    }

    /// Binding surface: singular render-request JSON on a warm renderer.
    pub async fn render_image_request(
        &mut self,
        glb: &[u8],
        options_json: &str,
    ) -> Result<Vec<u8>, RenderError> {
        let (options, format) = RenderRequest::from_json(options_json)?.resolve()?;
        let view = singular_view(&options);
        let (mut images, _) = self
            .render_images(glb, &options, format, std::slice::from_ref(&view), None)
            .await?;
        Ok(images.remove(0))
    }

    /// Binding surface: plural render-request JSON on a warm renderer. The
    /// request's `timings: true` flag opts into stage timings; `now` supplies
    /// the clock on wasm (native self-clocks via `Instant`).
    pub async fn render_images_request(
        &mut self,
        glb: &[u8],
        options_json: &str,
        now: Option<&TimingsClock>,
    ) -> Result<(Vec<Vec<u8>>, Option<RenderBatchTimings>), RenderError> {
        let (options, format, views, want_timings) =
            RenderImagesRequest::from_json(options_json)?.resolve()?;
        let fallback = fallback_clock();
        let stage_clock = stage_clock(want_timings, now, fallback.as_deref())?;
        self.render_images(glb, &options, format, &views, stage_clock)
            .await
    }
}

fn singular_view(options: &RenderOptions) -> RenderView {
    RenderView {
        id: String::new(),
        visible_primitives: None,
        label: options.label.clone(),
        camera: options.camera.clone(),
        width: None,
        height: None,
        format: None,
    }
}

/// The clock a `timings: true` request measures with when the host supplies
/// none: native self-clocks via `Instant`.
#[cfg(not(target_arch = "wasm32"))]
fn fallback_clock() -> Option<Box<TimingsClock>> {
    let epoch = std::time::Instant::now();
    Some(Box::new(move || epoch.elapsed().as_secs_f64() * 1000.0))
}

/// Wasm has no ambient clock, so there is nothing to fall back to: a timed
/// request there must carry the host's own.
#[cfg(target_arch = "wasm32")]
fn fallback_clock() -> Option<Box<TimingsClock>> {
    None
}

/// Resolve the clock the stage timings are measured with, or `None` when the
/// request did not ask for timings.
fn stage_clock<'a>(
    want_timings: bool,
    now: Option<&'a TimingsClock>,
    fallback: Option<&'a TimingsClock>,
) -> Result<Option<&'a TimingsClock>, RenderError> {
    if !want_timings {
        return Ok(None);
    }
    let clock = now.or(fallback);
    #[cfg(target_arch = "wasm32")]
    if clock.is_none() {
        return Err(RenderError::Parse(
            "timings require a host clock on wasm".into(),
        ));
    }
    Ok(clock)
}

/// Render a kernel GLB to straight-alpha RGBA8 (sRGB-encoded) pixels — the
/// encoders' own input, which `ImageFormat::Raw` hands back verbatim.
pub async fn render_rgba(glb: &[u8], options: &RenderOptions) -> Result<Rendered, RenderError> {
    validate_options(options)?;
    // Reject before any GPU work: parse and prepare precede device creation.
    let parsed = parse_scene(glb, options)?;
    let prepared = capture_overlay::prepare_view(&parsed, options)?;
    let entry = render::PlanEntry {
        id: String::new(),
        options: options.clone(),
        // Unused: the RGBA path stops before encode.
        format: ImageFormat::Png,
        prepared,
    };
    let mut renderer = Renderer::new(wgpu::PowerPreference::HighPerformance).await?;
    let mut scene = render::Scene::new(parsed);
    let result = async {
        let mut presentation = renderer.prepare_presentation(&scene.parsed, &entry.options)?;
        if let Some(surface) = scene.parsed.implicit.clone() {
            renderer.prepare_implicit(&surface).await?;
            if let Some(field) = renderer
                .trace_field_ground(&surface, &scene.parsed, &[&entry.options])
                .await?
            {
                presentation.ground =
                    ground::GroundPlan::with_field(&scene.parsed, [&entry.options], Some(&field));
            }
        }
        let buffers = renderer.ensure_uploaded(&mut scene)?;
        renderer
            .render_entry_to_rgba(buffers, &presentation, &entry)
            .await
    }
    .await;
    renderer.destroy();
    result
}

/// Render a kernel GLB straight to encoded image bytes.
pub async fn render_image(
    glb: &[u8],
    options: &RenderOptions,
    format: ImageFormat,
) -> Result<Vec<u8>, RenderError> {
    let view = singular_view(options);
    let mut images = render_images(glb, options, format, std::slice::from_ref(&view)).await?;
    Ok(images.remove(0))
}

/// Render ordered views while parsing and uploading the GLB only once.
pub async fn render_images(
    glb: &[u8],
    options: &RenderOptions,
    format: ImageFormat,
    views: &[RenderView],
) -> Result<Vec<Vec<u8>>, RenderError> {
    render_once(glb, options, format, views, None)
        .await
        .map(|(images, _)| images)
}

/// Benchmark entry using the production batch path plus a caller-provided clock.
pub async fn render_images_timed(
    glb: &[u8],
    options: &RenderOptions,
    format: ImageFormat,
    views: &[RenderView],
    now: &TimingsClock,
) -> Result<(Vec<Vec<u8>>, RenderBatchTimings), RenderError> {
    let (images, timings) = render_once(glb, options, format, views, Some(now)).await?;
    Ok((images, timings.expect("timings requested")))
}

/// One-call surface for the wasm/napi bindings: parse the TS façade's JSON
/// render request (see [`RenderRequest`]), render, encode.
pub async fn render_image_request(glb: &[u8], options_json: &str) -> Result<Vec<u8>, RenderError> {
    let (options, format) = RenderRequest::from_json(options_json)?.resolve()?;
    render_image(glb, &options, format).await
}

/// Binding surface for an ordered plural request. The request's
/// `timings: true` flag opts into stage timings; `now` supplies the clock on
/// wasm (native self-clocks via `Instant`).
pub async fn render_images_request(
    glb: &[u8],
    options_json: &str,
    now: Option<&TimingsClock>,
) -> Result<(Vec<Vec<u8>>, Option<RenderBatchTimings>), RenderError> {
    let (options, format, views, want_timings) =
        RenderImagesRequest::from_json(options_json)?.resolve()?;
    let fallback = fallback_clock();
    let stage_clock = stage_clock(want_timings, now, fallback.as_deref())?;
    render_once(glb, &options, format, &views, stage_clock).await
}

/// Describe the adapter a [`Renderer`] built from `options_json` would bind,
/// as JSON: `{"backend","name","deviceType"}`, or `None` when the host has no
/// adapter. Lets consumers distinguish absent WebGPU from a software (`"cpu"`)
/// adapter before committing, and lets CI assert the expected backend
/// (Metal/lavapipe/WARP). Only invalid options are an error: having no adapter
/// is an answer.
pub async fn describe_adapter(options_json: Option<&str>) -> Result<Option<String>, RenderError> {
    let power = CreateRendererRequest::from_json(options_json)?.resolve()?;
    Ok(adapter_description(
        render::request_adapter(power).await.ok(),
    ))
}

/// wgpu reports "no adapter" as a request error; the probe reports it as
/// `None`, which is what every caller of the probe wants back.
fn adapter_description(adapter: Option<wgpu::Adapter>) -> Option<String> {
    let info = adapter?.get_info();
    Some(
        serde_json::json!({
            "backend": info.backend.to_str(),
            "name": info.name,
            "deviceType": device_type_name(info.device_type),
        })
        .to_string(),
    )
}

/// wgpu's device classes under the names the published `AdapterInfo` uses.
fn device_type_name(device_type: wgpu::DeviceType) -> &'static str {
    match device_type {
        wgpu::DeviceType::DiscreteGpu => "discrete-gpu",
        wgpu::DeviceType::IntegratedGpu => "integrated-gpu",
        wgpu::DeviceType::VirtualGpu => "virtual-gpu",
        wgpu::DeviceType::Cpu => "cpu",
        wgpu::DeviceType::Other => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::json;

    use super::*;

    #[test]
    fn view_lights_keep_view_space_and_convert_world_space() {
        let light = ResolvedLight {
            direction: [1.0, 2.0, 3.0],
            color: [0.5, 0.5, 0.5],
        };
        let mut rig = ResolvedLighting {
            lights: vec![light],
            headlamp: None,
            ..ResolvedLighting::studio()
        };
        let flip = |[x, y, z]: [f32; 3]| [-x, -y, -z];
        assert_eq!(rig.view_lights(flip), vec![([1.0, 2.0, 3.0], [0.5; 3])]);
        rig.space = LightingSpace::World;
        assert_eq!(rig.view_lights(flip), vec![([-1.0, -2.0, -3.0], [0.5; 3])]);
    }

    const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/gear-12.glb");
    /// [`FIXTURE`] is not watertight, so section requests need their own.
    const SECTION_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/racing-drone-section-repro.glb");

    fn material_variant(metallic: f32, roughness: f32) -> Vec<u8> {
        let parsed = gltf::binary::Glb::from_slice(FIXTURE).expect("fixture");
        let mut document: serde_json::Value =
            serde_json::from_slice(&parsed.json).expect("fixture JSON");
        document["materials"][0]["pbrMetallicRoughness"]["metallicFactor"] = json!(metallic);
        document["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"] = json!(roughness);
        gltf::binary::Glb {
            header: gltf::binary::Header {
                magic: *b"glTF",
                version: 2,
                length: 0,
            },
            json: Cow::Owned(serde_json::to_vec(&document).expect("variant JSON")),
            bin: parsed.bin.map(|bytes| Cow::Owned(bytes.into_owned())),
        }
        .to_vec()
        .expect("variant GLB")
    }

    fn view(id: &str) -> RenderView {
        RenderView {
            id: id.into(),
            visible_primitives: None,
            label: None,
            camera: RenderCamera::default(),
            width: None,
            height: None,
            format: None,
        }
    }

    #[test]
    fn public_defaults_are_locked() {
        let options = RenderOptions::default();
        assert_eq!(options.width, 768);
        assert_eq!(options.height, 432);
        assert_eq!(options.camera, RenderCamera::default());
        assert_eq!(options.line_width, 3.0);
        assert!(options.surfaces);
        assert!(options.lines);
        assert!(options.visible_primitives.is_none());
        assert!(options.sections.is_none());
        assert_eq!(options.camera.projection_kind(), Projection::Perspective);
        assert_eq!(options.background, None);
        assert_eq!(options.label, None);
        assert!(!options.axes);
        assert!(options.label.is_none());
        assert!(!options.scale_bar);
        assert_eq!(options.lighting, ResolvedLighting::studio());
        assert_eq!(ResolvedLighting::default(), ResolvedLighting::studio());
        // The Tau viewer's default dark-scheme rig: headlamp 1.5 offset two
        // radii right and up, ambient 0.1 x 1.15, neutral room at 1, exposure 1.
        assert!(options.lighting.lights.is_empty());
        assert_eq!(
            options.lighting.headlamp,
            Some(Headlamp {
                intensity: 1.5,
                right_offset: 2.0,
                up_offset: 2.0
            })
        );
        assert_eq!(options.lighting.ambient, 0.1 * 1.15 / std::f32::consts::PI);
        assert_eq!(options.lighting.exposure, 1.0);
        assert!(options.lighting.environment);
        assert_eq!(options.lighting.environment_source, EnvironmentSource::Room);
        assert_eq!(options.lighting.environment_intensity, 1.0);
        assert_eq!(options.lighting.space, LightingSpace::View);
        assert_eq!(
            options.world_axes,
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
        );
        assert_eq!(LightingSpace::default(), LightingSpace::View);
        assert_eq!(Projection::default(), Projection::Perspective);
    }

    #[test]
    fn error_display_contract_is_locked() {
        let cases = [
            (RenderError::Parse("bad glb".into()), "parse: bad glb"),
            (
                RenderError::AdapterUnavailable("no adapter".into()),
                "adapter-unavailable: no adapter",
            ),
            (RenderError::Gpu("device lost".into()), "gpu: device lost"),
            (
                RenderError::DriverUnsupported("lavapipe".into()),
                "driver-unsupported: lavapipe",
            ),
            (
                RenderError::Encode("transparent jpeg".into()),
                "encode: transparent jpeg",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
            assert!(std::error::Error::source(&error).is_none());
        }
    }

    #[test]
    fn option_validation_covers_every_rejection() {
        let invalid = [
            RenderOptions {
                width: 15,
                ..Default::default()
            },
            RenderOptions {
                height: 8193,
                ..Default::default()
            },
            RenderOptions {
                width: 191,
                axes: true,
                ..Default::default()
            },
            RenderOptions {
                height: 191,
                scale_bar: true,
                ..Default::default()
            },
            RenderOptions {
                line_width: f32::NAN,
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 0.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: None,
                },
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fit {
                    direction: [f32::NAN, 0.0, 1.0],
                    up: [0.0, 1.0, 0.0],
                    padding_factor: 0.9,
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                },
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fit {
                    direction: [0.612_372_46, 0.5, 0.612_372_46],
                    up: [0.0, 1.0, 0.0],
                    padding_factor: 0.49,
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                },
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fit {
                    direction: [0.612_372_46, 0.5, 0.612_372_46],
                    up: [0.0, 1.0, 0.0],
                    padding_factor: 0.9,
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 0.0,
                        zoom: 1.0,
                    },
                },
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 2.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Orthographic {
                        vertical_span: Some(-1.0),
                        zoom: 1.0,
                    },
                    clipping: None,
                },
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 2.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: Some(ClipPlanes {
                        near: 1.0,
                        far: 1.0,
                    }),
                },
                ..Default::default()
            },
            RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 2.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 0.0, 1.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: None,
                },
                ..Default::default()
            },
            RenderOptions {
                visible_primitives: Some(vec![
                    PrimitiveRef {
                        node_index: 0,
                        mesh_index: 0,
                        primitive_index: 0,
                    },
                    PrimitiveRef {
                        node_index: 0,
                        mesh_index: 0,
                        primitive_index: 0,
                    },
                ]),
                ..Default::default()
            },
            RenderOptions {
                sections: Some(Sections {
                    planes: Vec::new(),
                    clip_surfaces: true,
                    clip_lines: true,
                }),
                ..Default::default()
            },
            RenderOptions {
                sections: Some(Sections {
                    planes: vec![SectionPlane {
                        point: [0.0; 3],
                        normal: [0.0; 3],
                    }],
                    clip_surfaces: true,
                    clip_lines: true,
                }),
                ..Default::default()
            },
            RenderOptions {
                sections: Some(Sections {
                    planes: vec![SectionPlane {
                        point: [f32::NAN, 0.0, 0.0],
                        normal: [1.0, 0.0, 0.0],
                    }],
                    clip_surfaces: true,
                    clip_lines: true,
                }),
                ..Default::default()
            },
        ];
        for options in invalid {
            assert!(validate_options(&options).is_err());
        }
        let ao = AmbientOcclusion {
            radius_pixels: Some(12.0),
            intensity: 3.0,
            distance_falloff: 0.2,
            ..AmbientOcclusion::default()
        };
        assert!(
            validate_options(&RenderOptions {
                ao: Some(ao),
                ..Default::default()
            })
            .is_ok()
        );
        assert!(
            validate_options(&RenderOptions {
                ao: Some(AmbientOcclusion {
                    radius_pixels: Some(0.0),
                    ..ao
                }),
                ..Default::default()
            })
            .is_err()
        );
        assert!(validate_options(&RenderOptions::default()).is_ok());
        for options in [
            RenderOptions {
                emitter_threshold: -1.0,
                ..RenderOptions::default()
            },
            RenderOptions {
                bloom: Some(Bloom {
                    strength: f32::INFINITY,
                    ..Bloom::default()
                }),
                ..RenderOptions::default()
            },
            RenderOptions {
                background_gradient: Some(BackgroundGradient {
                    angle: 180.0,
                    stops: vec![([1.0; 4], 0.0)],
                }),
                ..RenderOptions::default()
            },
        ] {
            assert!(validate_options(&options).is_err());
        }
        assert!(
            validate_options(&RenderOptions {
                sections: Some(Sections {
                    planes: vec![SectionPlane {
                        point: [0.0; 3],
                        normal: [1.0, 0.0, 0.0],
                    }],
                    clip_surfaces: true,
                    clip_lines: true,
                }),
                ..RenderOptions::default()
            })
            .is_ok()
        );
        assert!(
            validate_options(&RenderOptions {
                camera: RenderCamera::Fit {
                    direction: [0.612_372_46, 0.5, 0.612_372_46],
                    up: [0.0, 1.0, 0.0],
                    padding_factor: 0.9,
                    projection: CameraProjection::Orthographic {
                        vertical_span: None,
                        zoom: 1.0,
                    },
                },
                ..Default::default()
            })
            .is_ok()
        );
        assert!(
            validate_options(&RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 2.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: None,
                },
                ..Default::default()
            })
            .is_ok()
        );
    }

    #[test]
    fn view_context_preserves_every_error_variant() {
        assert_eq!(
            with_view(RenderError::Parse("x".into()), "").to_string(),
            "parse: x"
        );
        let cases = [
            RenderError::Parse("x".into()),
            RenderError::AdapterUnavailable("x".into()),
            RenderError::Gpu("x".into()),
            RenderError::Encode("x".into()),
            RenderError::DriverUnsupported("x".into()),
            RenderError::Shader("x".into()),
        ];
        for error in cases {
            assert!(
                with_view(error, "front")
                    .to_string()
                    .contains("view \"front\": x")
            );
        }
        assert!(with_view_result::<()>(Ok(()), "front").is_ok());
        assert_eq!(
            with_view_result::<()>(Err(RenderError::Gpu("lost".into())), "front")
                .unwrap_err()
                .to_string(),
            "gpu: view \"front\": lost"
        );
    }

    #[test]
    fn view_overrides_resolve_onto_shared_options() {
        let options = RenderOptions::default();
        let plain = resolved_view_options(&options, &view("front"));
        assert_eq!((plain.width, plain.height), (768, 432));
        assert_eq!(plain.camera, RenderCamera::default());

        let overridden = resolved_view_options(
            &options,
            &RenderView {
                width: Some(1536),
                height: Some(804),
                format: Some(ImageFormat::Jpeg { quality: 80 }),
                ..view("og")
            },
        );
        assert_eq!((overridden.width, overridden.height), (1536, 804));

        // A per-view dimension override outside the valid range rejects with
        // the view's identity attached.
        let bad = RenderView {
            width: Some(8),
            ..view("tiny")
        };
        let error = pollster::block_on(render_images(
            FIXTURE,
            &RenderOptions::default(),
            ImageFormat::Png,
            std::slice::from_ref(&bad),
        ))
        .unwrap_err();
        assert!(error.to_string().contains("view \"tiny\""), "{error}");
    }

    #[test]
    fn presentation_selection_validates_source_identity_and_fit_subjects() {
        let scene = parse_glb(FIXTURE).expect("fixture");
        let visible = RenderOptions {
            visible_primitives: Some(vec![PrimitiveRef {
                node_index: 0,
                mesh_index: 0,
                primitive_index: 0,
            }]),
            ..RenderOptions::default()
        };
        assert!(build_plan(&scene, &visible, ImageFormat::Png, &[view("front")]).is_ok());
        let unknown = RenderOptions {
            visible_primitives: Some(vec![PrimitiveRef {
                node_index: usize::MAX,
                mesh_index: 0,
                primitive_index: 0,
            }]),
            ..RenderOptions::default()
        };
        assert!(
            build_plan(&scene, &unknown, ImageFormat::Png, &[view("front")])
                .err()
                .expect("unknown source must fail")
                .to_string()
                .contains("does not match a reachable source")
        );

        let empty_fit = RenderOptions {
            visible_primitives: Some(Vec::new()),
            ..RenderOptions::default()
        };
        assert_eq!(
            build_plan(&scene, &empty_fit, ImageFormat::Png, &[view("front")])
                .err()
                .expect("empty fitted subject must fail")
                .to_string(),
            "parse: view \"front\": fitted camera has no eligible geometry to frame"
        );
        let fixed = RenderOptions {
            camera: RenderCamera::Fixed {
                position: [0.0, 0.0, 10.0],
                target: [0.0; 3],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                },
                clipping: None,
            },
            ..empty_fit
        };
        let fixed_view = RenderView {
            id: "front".into(),
            visible_primitives: None,
            label: None,
            camera: fixed.camera.clone(),
            width: None,
            height: None,
            format: None,
        };
        assert!(build_plan(&scene, &fixed, ImageFormat::Png, &[fixed_view]).is_ok());

        let selected = RenderView {
            visible_primitives: Some(vec![PrimitiveRef {
                node_index: 0,
                mesh_index: 0,
                primitive_index: 0,
            }]),
            ..view("selected")
        };
        let plan = build_plan(
            &scene,
            &RenderOptions::default(),
            ImageFormat::Png,
            std::slice::from_ref(&selected),
        )
        .expect("per-view selection");
        assert_eq!(
            plan[0].options.visible_primitives,
            selected.visible_primitives
        );
        let sectioned = RenderOptions {
            sections: Some(Sections {
                planes: vec![SectionPlane {
                    point: [0.0; 3],
                    normal: [1.0, 0.0, 0.0],
                }],
                clip_surfaces: true,
                clip_lines: true,
            }),
            ..Default::default()
        };
        assert_eq!(
            build_plan(&scene, &sectioned, ImageFormat::Png, &[selected])
                .err()
                .expect("per-view sections must reject")
                .to_string(),
            "parse: views[selected]: per-view visiblePrimitives with sections is unsupported"
        );
    }

    #[test]
    fn public_requests_reject_before_gpu_work() {
        let invalid_options = RenderOptions {
            width: 1,
            ..Default::default()
        };
        assert!(pollster::block_on(render_rgba(FIXTURE, &invalid_options)).is_err());
        assert!(pollster::block_on(render_rgba(b"bad", &RenderOptions::default())).is_err());
        assert!(
            pollster::block_on(render_image(
                b"bad",
                &RenderOptions::default(),
                ImageFormat::Png,
            ))
            .is_err()
        );
        assert!(
            pollster::block_on(render_images(
                FIXTURE,
                &RenderOptions::default(),
                ImageFormat::Png,
                &[],
            ))
            .is_err()
        );
        assert!(
            pollster::block_on(render_images_timed(
                b"bad",
                &RenderOptions::default(),
                ImageFormat::Png,
                &[view("front")],
                &|| 0.0,
            ))
            .is_err()
        );
        assert!(pollster::block_on(render_image_request(FIXTURE, "{")).is_err());
        assert!(pollster::block_on(render_image_request(FIXTURE, r#"{"width":1}"#)).is_err());
        assert!(pollster::block_on(render_images_request(FIXTURE, "{}", None)).is_err());
        assert!(
            pollster::block_on(render_images_request(
                FIXTURE,
                r#"{"views":[{"id":"x","phi":null,"theta":0}]}"#,
                None,
            ))
            .is_err()
        );
        assert!(
            pollster::block_on(Renderer::from_request(Some(
                r#"{"powerPreference":"turbo"}"#
            )))
            .is_err()
        );

        let front = view("bad");
        assert!(
            pollster::block_on(render_images(
                FIXTURE,
                &invalid_options,
                ImageFormat::Png,
                std::slice::from_ref(&front),
            ))
            .is_err()
        );
        assert!(
            pollster::block_on(render_images(
                FIXTURE,
                &RenderOptions::default(),
                ImageFormat::Png,
                &[RenderView {
                    camera: RenderCamera::Fixed {
                        position: [0.0, 0.0, 0.0],
                        target: [0.0, 0.0, 0.0],
                        up: [0.0, 1.0, 0.0],
                        projection: CameraProjection::Perspective {
                            vertical_field_of_view_deg: 45.0,
                            zoom: 1.0,
                        },
                        clipping: None,
                    },
                    ..front.clone()
                }],
            ))
            .is_err()
        );
        // A per-view overlay that cannot be laid out fails inside `build_plan`,
        // still before any GPU work.
        assert!(
            pollster::block_on(render_images(
                FIXTURE,
                &RenderOptions {
                    width: 192,
                    height: 192,
                    ..Default::default()
                },
                ImageFormat::Png,
                &[RenderView {
                    label: Some("W".repeat(64)),
                    ..front.clone()
                }],
            ))
            .is_err()
        );
    }

    #[test]
    fn gpu_public_surface_renders_and_times_stages() {
        let options = RenderOptions {
            width: 192,
            height: 192,
            background: Some([1.0, 1.0, 1.0, 1.0]),
            label: Some("Front".into()),
            axes: true,
            scale_bar: true,
            ..Default::default()
        };
        let views = [RenderView {
            label: Some("Front".into()),
            ..view("front")
        }];

        let rendered = pollster::block_on(render_rgba(FIXTURE, &options)).expect("RGBA render");
        assert_eq!(rendered.width, 192);
        assert_eq!(rendered.height, 192);
        let material_options = RenderOptions {
            width: 192,
            height: 192,
            ..Default::default()
        };
        let baseline =
            pollster::block_on(render_rgba(FIXTURE, &material_options)).expect("baseline material");
        let polished_metal =
            pollster::block_on(render_rgba(&material_variant(1.0, 0.05), &material_options))
                .expect("polished metal material");
        let polished_metal_repeat =
            pollster::block_on(render_rgba(&material_variant(1.0, 0.05), &material_options))
                .expect("repeated polished metal material");
        assert_ne!(baseline.rgba, polished_metal.rgba);
        assert_eq!(polished_metal.rgba, polished_metal_repeat.rgba);

        let png = pollster::block_on(render_image(FIXTURE, &options, ImageFormat::Png))
            .expect("PNG render");
        assert_eq!(&png[..4], &[0x89, 0x50, 0x4e, 0x47]);

        let images = pollster::block_on(render_images(
            FIXTURE,
            &options,
            ImageFormat::WebP { quality: 100 },
            &views,
        ))
        .expect("batch render");
        assert_eq!(&images[0][..4], b"RIFF");

        let tick = AtomicU64::new(0);
        let clock = move || (tick.fetch_add(1, Ordering::Relaxed) + 1) as f64;
        let (_, timings) = pollster::block_on(render_images_timed(
            FIXTURE,
            &options,
            ImageFormat::Png,
            &views,
            &clock,
        ))
        .expect("timed render");
        assert_eq!(timings.glb_parses, 1);
        assert_eq!(timings.adapter_device_requests, 1);
        assert_eq!(timings.presentation_builds, 1);
        assert_eq!(timings.scene_uploads, 1);
        assert_eq!(timings.views[0].id, "front");
        assert!(timings.views[0].encode > 0.0);

        let request = r#"{"format":"png","width":192,"height":192,"background":[1,1,1,1]}"#;
        assert!(pollster::block_on(render_image_request(FIXTURE, request)).is_ok());
        let plural = r#"{"format":"png","width":192,"height":192,"background":[1,1,1,1],"views":[{"id":"front"}]}"#;
        assert!(pollster::block_on(render_images_request(FIXTURE, plural, None)).is_ok());
        // A section request takes the topology-aware parse path, so it needs a
        // watertight subject: the gear fixture's flat cap faces are not, and
        // fail certification by design.
        let sectioned = r#"{"format":"png","width":64,"height":64,"world":{"up":"+z","forward":"-y","unit":"meter"},"sections":{"planes":[{"point":[0,0,0],"normal":[1,0,0]}]}}"#;
        assert!(pollster::block_on(render_image_request(SECTION_FIXTURE, sectioned)).is_ok());
        let section_batch = r#"{"format":"raw","width":64,"height":64,"timings":true,"views":[{"id":"cut"}],"sections":{"planes":[{"point":[0,0,0],"normal":[1,0,0]}]}}"#;
        let (cut_images, cut_timings) = pollster::block_on(render_images_request(
            SECTION_FIXTURE,
            section_batch,
            Some(&clock),
        ))
        .expect("timed section request");
        assert_eq!(cut_images.len(), 1);
        let cut_timings = cut_timings.expect("requested section timings");
        assert!(!cut_timings.sections.is_empty());
        assert!(
            cut_timings
                .sections
                .iter()
                .all(|section| section.plane == 0)
        );
        assert_eq!(cut_timings.views[0].id, "cut");
        let raw = pollster::block_on(render_image_request(
            FIXTURE,
            r#"{"format":"raw","width":192,"height":192}"#,
        ))
        .expect("raw request");
        assert_eq!(raw.len(), 192 * 192 * 4);
        let adapter: serde_json::Value = serde_json::from_str(
            &pollster::block_on(describe_adapter(Some(r#"{"powerPreference":"low-power"}"#)))
                .expect("adapter description")
                .expect("an adapter on a test host"),
        )
        .expect("adapter JSON");
        assert!(
            ["metal", "vulkan", "dx12", "webgpu"]
                .contains(&adapter["backend"].as_str().expect("backend"))
        );
        assert!(adapter["name"].is_string());
        assert!(
            [
                "discrete-gpu",
                "integrated-gpu",
                "virtual-gpu",
                "cpu",
                "unknown"
            ]
            .contains(&adapter["deviceType"].as_str().expect("deviceType"))
        );

        #[cfg(feature = "bench")]
        {
            let benchmark = pollster::block_on(bench::bench_multi_view(FIXTURE, 192, 192, &clock))
                .expect("multi-view benchmark");
            assert_eq!(benchmark["variants"].as_array().map(Vec::len), Some(8));
            // The gear fixture's cap faces are not watertight, so the plane
            // slices it directly instead of losing the section leg.
            let sections = benchmark["variants"][0]["batch"]["timings"]["sections"]
                .as_array()
                .expect("section reports");
            assert!(!sections.is_empty());
            assert!(sections.iter().all(|report| report["certified"] == false));
            assert!(
                benchmark["variants"][0]["batch"]["timings"]["capBuild"]
                    .as_f64()
                    .is_some_and(|duration| duration > 0.0)
            );
        }
    }

    #[test]
    fn device_types_map_to_the_published_kebab_case_names() {
        let names: Vec<&str> = [
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::IntegratedGpu,
            wgpu::DeviceType::VirtualGpu,
            wgpu::DeviceType::Cpu,
            wgpu::DeviceType::Other,
        ]
        .into_iter()
        .map(device_type_name)
        .collect();
        assert_eq!(
            names,
            [
                "discrete-gpu",
                "integrated-gpu",
                "virtual-gpu",
                "cpu",
                "unknown"
            ]
        );
    }

    #[test]
    fn a_host_with_no_adapter_describes_nothing() {
        assert_eq!(adapter_description(None), None);
    }

    #[test]
    fn timings_serialize_camel_cased_json() {
        let timings = RenderBatchTimings {
            parse: 1.5,
            setup: 2.0,
            cap_build: 0.5,
            upload: 1.0,
            peak_readback_bytes: 4096,
            glb_parses: 1,
            adapter_device_requests: 0,
            pipeline_sets: 0,
            presentation_builds: 1,
            scene_uploads: 1,
            target_allocations: 0,
            views: vec![RenderViewTimings {
                id: "front".into(),
                render: 3.0,
                overlay: 0.0,
                encode: 4.0,
            }],
            sections: vec![RenderSectionSourceTimings {
                plane: 0,
                node_index: 2,
                mesh_index: 1,
                primitive_index: 0,
                certified: false,
                closed_loops: 20,
                open_chains: 1,
            }],
        };
        let json: serde_json::Value = serde_json::from_str(&timings.to_json()).expect("valid JSON");
        assert_eq!(
            json["sections"][0],
            serde_json::json!({
                "plane": 0,
                "nodeIndex": 2,
                "meshIndex": 1,
                "primitiveIndex": 0,
                "certified": false,
                "closedLoops": 20,
                "openChains": 1,
            })
        );
        assert_eq!(json["parse"], 1.5);
        assert_eq!(json["capBuild"], 0.5);
        assert_eq!(json["adapterDeviceRequests"], 0);
        assert_eq!(json["presentationBuilds"], 1);
        assert_eq!(json["views"][0]["encode"], 4.0);
    }

    #[test]
    fn encode_failures_carry_through_the_plan_executor() {
        // A transparent JPEG passes validation and fails at encode, exercising
        // the executor's error propagation on both the singular fast path and
        // the parallel batch path.
        let singular = pollster::block_on(render_image(
            FIXTURE,
            &RenderOptions::default(),
            ImageFormat::Jpeg { quality: 85 },
        ))
        .unwrap_err();
        assert!(singular.to_string().starts_with("encode:"), "{singular}");

        let batch = pollster::block_on(render_images(
            FIXTURE,
            &RenderOptions::default(),
            ImageFormat::Jpeg { quality: 85 },
            &[view("iso"), view("front")],
        ))
        .unwrap_err();
        assert!(batch.to_string().starts_with("encode: view \"iso\":"));
    }

    #[test]
    fn warm_renderer_reuses_the_device_across_calls_and_plans() {
        let mut renderer = pollster::block_on(Renderer::from_request(None)).expect("renderer");
        let options = RenderOptions {
            width: 192,
            height: 192,
            ..Default::default()
        };

        // One-shot sugar and the warm renderer must produce identical bytes.
        let cold = pollster::block_on(render_image(FIXTURE, &options, ImageFormat::Png))
            .expect("cold render");
        let warm = pollster::block_on(
            renderer.render_image_request(FIXTURE, r#"{"format":"png","width":192,"height":192}"#),
        )
        .expect("warm render");
        assert_eq!(cold, warm);

        // The second call reuses the device: the timed counters attribute zero
        // adapter/device requests and zero pipeline builds to the call.
        let plural = r#"{"format":"png","width":192,"height":192,"timings":true,"views":[{"id":"front"},{"id":"top"}]}"#;
        let (images, timings) =
            pollster::block_on(renderer.render_images_request(FIXTURE, plural, None))
                .expect("warm batch");
        assert_eq!(images.len(), 2);
        let timings = timings.expect("timings requested");
        assert_eq!(timings.adapter_device_requests, 0);
        assert_eq!(timings.pipeline_sets, 0);
        assert_eq!(timings.presentation_builds, 1);
        assert_eq!(timings.target_allocations, 0);
        assert_eq!(timings.scene_uploads, 1);
        assert_eq!(timings.views.len(), 2);
        assert!(timings.views[0].encode > 0.0);

        // R15: per-view output overrides — a mixed-size, mixed-format ladder
        // in one plan call, byte-identical to the equivalent singular calls.
        let ladder = r#"{"format":"png","width":192,"height":192,"views":[{"id":"card"},{"id":"og","width":256,"height":256},{"id":"hero","width":256,"height":256,"format":"webp","quality":0.9}]}"#;
        let (ladder_images, _) =
            pollster::block_on(renderer.render_images_request(FIXTURE, ladder, None))
                .expect("ladder");
        assert_eq!(ladder_images.len(), 3);
        let og_singular = pollster::block_on(
            renderer.render_image_request(FIXTURE, r#"{"format":"png","width":256,"height":256}"#),
        )
        .expect("og singular");
        let hero_singular = pollster::block_on(renderer.render_image_request(
            FIXTURE,
            r#"{"format":"webp","quality":0.9,"width":256,"height":256}"#,
        ))
        .expect("hero singular");
        assert_eq!(ladder_images[0], cold);
        assert_eq!(ladder_images[1], og_singular);
        assert_eq!(ladder_images[2], hero_singular);
        assert_eq!(&ladder_images[2][..4], b"RIFF");

        // `format: "raw"` is the same pathway with the encoder replaced by a
        // copy: its bytes are exactly the pixels a lossless encoder compresses.
        let raw = pollster::block_on(
            renderer.render_image_request(FIXTURE, r#"{"format":"raw","width":192,"height":192}"#),
        )
        .expect("raw");
        assert_eq!(raw.len(), 192 * 192 * 4);
        let lossless = pollster::block_on(renderer.render_image_request(
            FIXTURE,
            r#"{"format":"webp","quality":1,"width":192,"height":192}"#,
        ))
        .expect("lossless webp");
        let mut decoder =
            image_webp::WebPDecoder::new(std::io::Cursor::new(&lossless)).expect("decoder");
        assert_eq!(decoder.dimensions(), (192, 192));
        let mut decoded = vec![0u8; decoder.output_buffer_size().expect("size")];
        decoder.read_image(&mut decoded).expect("decode");
        assert_eq!(decoded, raw);
        // A mixed plan carries both kinds in one crossing, and the raw entry
        // matches the singular raw call byte for byte.
        let (mixed, _) = pollster::block_on(renderer.render_images_request(
            FIXTURE,
            r#"{"format":"webp","quality":1,"width":192,"height":192,"views":[{"id":"thumb"},{"id":"frame","format":"raw"}]}"#,
            None,
        ))
        .expect("mixed plan");
        assert_eq!(&mixed[0][..4], b"RIFF");
        assert_eq!(mixed[0], lossless);
        assert_eq!(mixed[1], raw);

        // A caller-supplied clock takes precedence over the native fallback,
        // on both the warm-renderer and one-shot request paths.
        let host_clock = || 42.0;
        let timed_request =
            r#"{"format":"png","width":192,"height":192,"timings":true,"views":[{"id":"front"}]}"#;
        let (_, hosted) = pollster::block_on(renderer.render_images_request(
            FIXTURE,
            timed_request,
            Some(&host_clock),
        ))
        .expect("hosted clock timings");
        assert_eq!(hosted.expect("timings").parse, 0.0);
        let (_, free_hosted) = pollster::block_on(render_images_request(
            FIXTURE,
            timed_request,
            Some(&host_clock),
        ))
        .expect("free hosted clock timings");
        assert_eq!(free_hosted.expect("timings").parse, 0.0);
        // Without a host clock, native self-clocks via Instant.
        let (_, fallback) = pollster::block_on(render_images_request(FIXTURE, timed_request, None))
            .expect("fallback clock timings");
        assert!(fallback.expect("timings").views[0].encode >= 0.0);

        // The typed warm entry rejects an empty plan before any GPU work.
        assert!(
            pollster::block_on(renderer.render_images(
                FIXTURE,
                &RenderOptions::default(),
                ImageFormat::Png,
                &[],
                None,
            ))
            .is_err()
        );

        renderer.destroy();
    }

    /// Each view here changes the output size, so beginning it retires the
    /// target set whose readback the previous view is still mapping. Retiring
    /// destroys the targets' textures, but the in-flight readback must outlive
    /// them or its map fails.
    #[test]
    fn target_turnover_keeps_the_in_flight_readback() {
        let mut renderer = pollster::block_on(Renderer::from_request(None)).expect("renderer");
        let allocations = renderer.counters().target_allocations;
        let (images, _) = pollster::block_on(renderer.render_images_request(
            FIXTURE,
            r#"{"format":"raw","views":[
                {"id":"a","width":64,"height":48},
                {"id":"b","width":96,"height":64},
                {"id":"c","width":64,"height":48}]}"#,
            None,
        ))
        .expect("mixed-size plan");
        assert_eq!(renderer.counters().target_allocations - allocations, 3);
        assert_eq!(images[0].len(), 64 * 48 * 4);
        assert_eq!(images[1].len(), 96 * 64 * 4);
        assert_eq!(images[0], images[2]);
        renderer.destroy();
    }

    /// The surface pipeline takes a slope-scaled depth bias only when line
    /// geometry actually draws. `visiblePrimitives` can exclude every line
    /// primitive while `lines` stays on, and that view must be the same render
    /// as the one that turns lines off — same bytes, and the same pipeline, so
    /// the bytes cannot fork on a host whose depth interpolation differs from
    /// this one's.
    #[test]
    fn excluded_line_primitives_do_not_bias_surfaces() {
        // Mesh 0 holds a TRIANGLES primitive (0) and a LINES primitive (1),
        // instanced at nodes 1 and 2.
        const LINES_FIXTURE: &[u8] =
            include_bytes!("../../../tests/fixtures/interleaved-instanced-lines.glb");
        const SIZE: &str = r#""format":"png","width":96,"height":96,"timings":true"#;
        const SURFACES: &str = r#""visiblePrimitives":[
            {"nodeIndex":1,"meshIndex":0,"primitiveIndex":0},
            {"nodeIndex":2,"meshIndex":0,"primitiveIndex":0}]"#;
        let mut renderer = pollster::block_on(Renderer::from_request(None)).expect("renderer");
        let render = |renderer: &mut Renderer, tail: &str| {
            let (mut images, timings) = pollster::block_on(renderer.render_images_request(
                LINES_FIXTURE,
                &format!(r#"{{{SIZE},{tail},"views":[{{"id":"iso"}}]}}"#),
                None,
            ))
            .expect("render");
            (images.remove(0), timings.expect("timings").pipeline_sets)
        };

        // Lines off builds the unbiased surface pipeline; the selection that
        // excludes every line primitive must reuse it rather than compile the
        // biased one, and must land on the same bytes.
        let (disabled, _) = render(&mut renderer, r#""lines":false"#);
        let (selected, pipeline_sets) = render(&mut renderer, SURFACES);
        assert_eq!(
            pipeline_sets, 0,
            "excluded lines compiled a second pipeline"
        );
        assert_eq!(selected, disabled);
        // Guard the premise: this fixture really does draw lines.
        let (with_lines, _) = render(&mut renderer, r#""lines":true"#);
        assert_ne!(with_lines, disabled);
    }
}
