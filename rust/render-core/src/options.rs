//! Strict JSON request contracts shared by the WASM and N-API bindings.

use crate::encode::ImageFormat;
use crate::{
    AmbientOcclusion, AnalyticEnvironment, BackgroundGradient, Bloom, CameraProjection, ClipPlanes,
    EmitterLights, EnvironmentCard, EnvironmentSource, EnvironmentSurround, GroundContact,
    GroundLight, GroundOcclusion, GroundOptions, GroundPool, GroundShadow, Headlamp, LightingSpace,
    MAX_ENVIRONMENT_CARDS, MAX_GRADIENT_STOPS, MAX_LIGHTS, MAX_POSITIONAL_LIGHTS,
    MAX_SECTION_PLANES, PositionalLight, PrimitiveRef, RenderCamera, RenderError, RenderOptions,
    ResolvedLight, ResolvedLighting, SectionPlane, Sections, SpotCone, ToneMapping,
};
use serde::{Deserialize, Deserializer, de, de::DeserializeOwned};
use std::collections::HashSet;

pub(crate) const MIN_DIMENSION: u32 = 16;
pub(crate) const MAX_DIMENSION: u32 = 8_192;
pub(crate) const ANNOTATED_MIN_DIMENSION: u32 = 192;
const MAX_LIGHT_COLOR: f32 = 32.0;
const MAX_AMBIENT: f32 = 4.0;
const EXPOSURE_RANGE: std::ops::RangeInclusive<f32> = 0.01..=16.0;
const MAX_ENVIRONMENT_INTENSITY: f32 = 16.0;
/// Headlamp offsets, in scene radii.
const MAX_RIG_EXTENT: f32 = 64.0;
/// Card and surround radiance; the viewer's softbox key card is 30.
const RADIANCE_RANGE: std::ops::RangeInclusive<f32> = 0.0..=4_096.0;
/// Card width and height in degrees; `tan(size / 2)` diverges at 180.
const CARD_SIZE_RANGE: std::ops::RangeInclusive<f32> = 0.1..=170.0;
/// Card feather in degrees on the card's tangent plane.
const CARD_FEATHER_RANGE: std::ops::RangeInclusive<f32> = 0.0..=45.0;
/// Card corner radius as a fraction of the smaller half extent.
const CARD_ROUNDNESS_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;
const FIELD_OF_VIEW_RANGE: std::ops::RangeInclusive<f32> = 1.0..=179.0;
const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.01..=100.0;
const LINE_WIDTH_RANGE: std::ops::RangeInclusive<f32> = 0.25..=16.0;
/// Shorter than this and a direction carries no usable heading.
const MIN_DIRECTION_LENGTH: f32 = 1e-6;

/// Wire shape for fitted perspective/orthographic projection.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum FitProjectionRequest {
    Perspective {
        #[serde(rename = "verticalFieldOfView")]
        vertical_field_of_view: Option<f32>,
    },
    Orthographic,
}

/// Wire shape for a fixed perspective/orthographic projection.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum FixedProjectionRequest {
    Perspective {
        #[serde(rename = "verticalFieldOfView")]
        vertical_field_of_view: Option<f32>,
        zoom: Option<f32>,
    },
    Orthographic {
        #[serde(rename = "verticalSpan")]
        vertical_span: f32,
        zoom: Option<f32>,
    },
}

/// Explicit fixed-camera clipping distances.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipPlanesRequest {
    near: f32,
    far: f32,
}

/// Tagged fitted or fixed camera request.
#[derive(Debug, Deserialize)]
#[serde(tag = "framing", rename_all = "camelCase", deny_unknown_fields)]
pub enum CameraRequest {
    Fit {
        direction: Option<[f32; 3]>,
        up: Option<[f32; 3]>,
        margin: Option<f32>,
        projection: Option<FitProjectionRequest>,
    },
    Fixed {
        position: [f32; 3],
        target: [f32; 3],
        up: [f32; 3],
        projection: Option<FixedProjectionRequest>,
        clipping: Option<ClipPlanesRequest>,
    },
}

/// Wire shape for one light: directional unless `kind` names a point or a
/// spot light.
#[derive(Debug)]
pub enum LightRequest {
    Directional(DirectionalLightRequest),
    Point(PointLightRequest),
    Spot(SpotLightRequest),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectionalLightRequest {
    #[serde(default, rename = "kind")]
    _kind: Option<de::IgnoredAny>,
    direction: [f32; 3],
    color: [f32; 3],
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PointLightRequest {
    #[serde(rename = "kind")]
    _kind: de::IgnoredAny,
    position: [f32; 3],
    color: [f32; 3],
    intensity: f32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpotLightRequest {
    #[serde(rename = "kind")]
    _kind: de::IgnoredAny,
    position: [f32; 3],
    direction: [f32; 3],
    color: [f32; 3],
    intensity: f32,
    #[serde(default, deserialize_with = "present_number")]
    angle: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    penumbra: Option<f32>,
}

impl<'de> Deserialize<'de> for LightRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Branch on `kind`, so a field typo keeps serde's own message.
        let value = serde_json::Value::deserialize(deserializer)?;
        let parsed = match value.get("kind") {
            None => DirectionalLightRequest::deserialize(value).map(Self::Directional),
            Some(serde_json::Value::String(kind)) if kind == "directional" => {
                DirectionalLightRequest::deserialize(value).map(Self::Directional)
            }
            Some(serde_json::Value::String(kind)) if kind == "point" => {
                PointLightRequest::deserialize(value).map(Self::Point)
            }
            Some(serde_json::Value::String(kind)) if kind == "spot" => {
                SpotLightRequest::deserialize(value).map(Self::Spot)
            }
            Some(_) => return Err(de::Error::custom("light kind not directional/point/spot")),
        };
        parsed.map_err(de::Error::custom)
    }
}

/// Wire shape for the camera-relative headlamp; omitted fields keep the
/// viewer's values.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeadlampRequest {
    intensity: Option<f32>,
    right_offset: Option<f32>,
    up_offset: Option<f32>,
}

/// Wire shape for one analytic environment card.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvironmentCardRequest {
    direction: [f32; 3],
    size: [f32; 2],
    radiance: f32,
    #[serde(default, deserialize_with = "present_number")]
    roundness: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    feather_degrees: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    roll_degrees: Option<f32>,
}

/// Wire shape for an analytic environment's surround.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvironmentSurroundRequest {
    zenith: f32,
    horizon: f32,
    nadir: f32,
}

/// Wire shape for an environment object: a preset, or an analytic
/// environment of a surround and cards.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvironmentObjectRequest {
    preset: Option<String>,
    surround: Option<EnvironmentSurroundRequest>,
    cards: Option<Vec<EnvironmentCardRequest>>,
    intensity: Option<f32>,
    space: Option<String>,
}

/// `"studio"`, `"room"`, `"none"`, or an environment object.
#[derive(Debug)]
pub enum EnvironmentRequest {
    Named(String),
    Object(EnvironmentObjectRequest),
}

impl<'de> Deserialize<'de> for EnvironmentRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Branch on the JSON shape, as `LightingRequest` does, so a field typo
        // keeps serde's own message.
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::String(name) = value {
            return Ok(Self::Named(name));
        }
        EnvironmentObjectRequest::deserialize(value)
            .map(Self::Object)
            .map_err(de::Error::custom)
    }
}

/// Wire shape for an explicit rig. Omitted fields inherit the studio value,
/// except that an explicit `lights` array replaces the studio's headlamp
/// unless `headlamp` is given too.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LightingRigRequest {
    lights: Option<Vec<LightRequest>>,
    headlamp: Option<HeadlampRequest>,
    ambient: Option<f32>,
    environment: Option<EnvironmentRequest>,
    space: Option<String>,
    exposure: Option<f32>,
}

/// `"studio"` or an explicit rig.
#[derive(Debug)]
pub enum LightingRequest {
    Preset(String),
    Rig(Box<LightingRigRequest>),
}

/// Wire shape for one source glTF primitive instance.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrimitiveRefRequest {
    node_index: usize,
    mesh_index: usize,
    primitive_index: usize,
}

/// Wire shape for one world-space retained-half-space plane.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionPlaneRequest {
    point: [f32; 3],
    normal: [f32; 3],
}

/// Wire shape for configured sections.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SectionsRequest {
    planes: Vec<SectionPlaneRequest>,
    clip_surfaces: Option<bool>,
    clip_lines: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AoRequest {
    #[serde(default, deserialize_with = "present_number")]
    radius_pixels: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    intensity: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    distance_falloff: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    falloff_end_ratio: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    falloff_range: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    denoise_depth_tolerance: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    samples: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    resolution_scale: Option<f32>,
}

/// Wire shape for `emitters`: what counts as a light source.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmittersRequest {
    #[serde(default, deserialize_with = "present_number")]
    threshold: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    lights: Option<EmitterLightsRequest>,
}

/// Wire shape for `emitters.lights` overrides.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmitterLightsObjectRequest {
    #[serde(default, deserialize_with = "present_number")]
    gain: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    max_lights: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    patch_directionality: Option<f32>,
}

/// `emitters.lights`: a boolean switch or an object, which switches it on.
#[derive(Debug)]
pub enum EmitterLightsRequest {
    Switch(bool),
    Object(EmitterLightsObjectRequest),
}

impl<'de> Deserialize<'de> for EmitterLightsRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::Bool(enabled) = value {
            return Ok(Self::Switch(enabled));
        }
        EmitterLightsObjectRequest::deserialize(value)
            .map(Self::Object)
            .map_err(de::Error::custom)
    }
}

/// Wire shape for `bloom`: `true` or `false`, or an object of overrides.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BloomObjectRequest {
    #[serde(default, deserialize_with = "present_number")]
    strength: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    radius: Option<f32>,
}

/// `bloom`: a boolean switch or an object, which switches it on.
#[derive(Debug)]
pub enum BloomRequest {
    Switch(bool),
    Object(BloomObjectRequest),
}

impl<'de> Deserialize<'de> for BloomRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::Bool(enabled) = value {
            return Ok(Self::Switch(enabled));
        }
        BloomObjectRequest::deserialize(value)
            .map(Self::Object)
            .map_err(de::Error::custom)
    }
}

/// Wire shape for one gradient stop: an sRGB straight-alpha colour and its
/// offset along the gradient line.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientStopRequest {
    offset: f32,
    color: [f32; 4],
}

/// Wire shape for a gradient `background`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientRequest {
    kind: String,
    // Read at full precision and reduced before narrowing, so a large angle
    // keeps its direction.
    #[serde(default, deserialize_with = "present")]
    angle: Option<f64>,
    stops: Vec<GradientStopRequest>,
}

/// `background`: a flat colour or a gradient.
#[derive(Debug)]
pub enum BackgroundRequest {
    Color([f32; 4]),
    Gradient(GradientRequest),
}

impl<'de> Deserialize<'de> for BackgroundRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.is_array() {
            return <[f32; 4]>::deserialize(value)
                .map(Self::Color)
                .map_err(de::Error::custom);
        }
        GradientRequest::deserialize(value)
            .map(Self::Gradient)
            .map_err(de::Error::custom)
    }
}

fn valid_color(color: [f32; 4]) -> bool {
    color
        .iter()
        .all(|channel| channel.is_finite() && (0.0..=1.0).contains(channel))
}

/// The one gradient admission rule, shared by request resolution and
/// `RenderOptions` validation.
pub(crate) fn validate_gradient(gradient: &BackgroundGradient) -> Result<(), RenderError> {
    if !gradient.angle.is_finite() {
        return Err(RenderError::Parse("background.angle must be finite".into()));
    }
    if !(2..=MAX_GRADIENT_STOPS).contains(&gradient.stops.len()) {
        return Err(RenderError::Parse(format!(
            "background.stops must contain between 2 and {MAX_GRADIENT_STOPS} stops"
        )));
    }
    let mut previous = 0.0;
    for (index, (color, offset)) in gradient.stops.iter().enumerate() {
        if !offset.is_finite() || !(previous..=1.0).contains(offset) {
            return Err(RenderError::Parse(format!(
                "background.stops[{index}].offset must be from {previous} to 1"
            )));
        }
        if !valid_color(*color) {
            return Err(RenderError::Parse(format!(
                "background.stops[{index}].color channels outside 0..=1"
            )));
        }
        previous = *offset;
    }
    Ok(())
}

fn resolve_background(
    request: Option<&BackgroundRequest>,
) -> Result<(Option<[f32; 4]>, Option<BackgroundGradient>), RenderError> {
    match request {
        None => Ok((None, None)),
        Some(BackgroundRequest::Color(color)) => Ok((Some(*color), None)),
        Some(BackgroundRequest::Gradient(gradient)) => {
            if gradient.kind != "linear" {
                return Err(RenderError::Parse(format!(
                    "background.kind {:?} not linear",
                    gradient.kind
                )));
            }
            let resolved = BackgroundGradient {
                angle: gradient
                    .angle
                    .map_or(180.0, |angle| angle.rem_euclid(360.0) as f32),
                stops: gradient
                    .stops
                    .iter()
                    .map(|stop| (stop.color, stop.offset))
                    .collect(),
            };
            validate_gradient(&resolved)?;
            Ok((None, Some(resolved)))
        }
    }
}

/// `true` or `false`, or an object of overrides, which switches it on.
#[derive(Debug)]
pub enum Toggle<T> {
    Switch(bool),
    Object(T),
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Toggle<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::Bool(enabled) = value {
            return Ok(Self::Switch(enabled));
        }
        T::deserialize(value)
            .map(Self::Object)
            .map_err(de::Error::custom)
    }
}

/// `None` when off, `fallback` when switched on, and `fallback` with an
/// object's overrides applied.
fn toggled<T, R: Default>(
    toggle: Option<&Toggle<T>>,
    fallback: Option<R>,
    apply: impl Fn(&T, R) -> R,
) -> Option<R> {
    match toggle {
        None => fallback,
        Some(Toggle::Switch(false)) => None,
        Some(Toggle::Switch(true)) => Some(R::default()),
        Some(Toggle::Object(object)) => Some(apply(object, R::default())),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundShadowRequest {
    #[serde(default, deserialize_with = "present_number")]
    opacity: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    gamma: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundContactRequest {
    #[serde(default, deserialize_with = "present_number")]
    opacity: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundLightRequest {
    #[serde(default, deserialize_with = "present")]
    color: Option<[f32; 4]>,
    #[serde(default, deserialize_with = "present_number")]
    opacity: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    falloff: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    min_falloff: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    extent: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundOcclusionRequest {
    #[serde(default, deserialize_with = "present_number")]
    strength: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    falloff: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    upward: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundPoolRequest {
    #[serde(default, deserialize_with = "present_number")]
    exposure: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    strength: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    extent: Option<f32>,
}

/// Wire shape for a `ground` object.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroundObjectRequest {
    #[serde(default, deserialize_with = "present")]
    color: Option<[f32; 4]>,
    #[serde(default, deserialize_with = "present")]
    shadow: Option<Toggle<GroundShadowRequest>>,
    #[serde(default, deserialize_with = "present")]
    contact: Option<Toggle<GroundContactRequest>>,
    #[serde(default, deserialize_with = "present")]
    light: Option<Toggle<GroundLightRequest>>,
    #[serde(default, deserialize_with = "present")]
    occlusion: Option<Toggle<GroundOcclusionRequest>>,
    #[serde(default, deserialize_with = "present")]
    pool: Option<Toggle<GroundPoolRequest>>,
    #[serde(default, deserialize_with = "present_number")]
    grounded: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    floating: Option<f32>,
    #[serde(default, deserialize_with = "present_number")]
    horizon_fade: Option<f32>,
}

/// `ground`: `true` for the viewer's floor, or an object of overrides.
pub type GroundRequest = Toggle<GroundObjectRequest>;

/// The one ground admission rule, shared by request resolution and
/// `RenderOptions` validation.
pub(crate) fn validate_ground(ground: &GroundOptions) -> Result<(), RenderError> {
    const UNIT: std::ops::RangeInclusive<f32> = 0.0..=1.0;
    let mut checks = vec![
        ("ground.grounded", ground.grounded, UNIT),
        ("ground.floating", ground.floating, 0.0..=10.0),
        ("ground.horizonFade", ground.horizon_fade, 0.1..=90.0),
    ];
    if let Some(shadow) = ground.shadow {
        checks.push(("ground.shadow.opacity", shadow.opacity, UNIT));
        checks.push(("ground.shadow.gamma", shadow.gamma, 0.1..=10.0));
    }
    if let Some(contact) = ground.contact {
        checks.push(("ground.contact.opacity", contact.opacity, UNIT));
    }
    if let Some(light) = ground.light {
        checks.push(("ground.light.opacity", light.opacity, UNIT));
        checks.push(("ground.light.falloff", light.falloff, 0.01..=100.0));
        checks.push(("ground.light.minFalloff", light.min_falloff, 0.0..=10.0));
        checks.push(("ground.light.extent", light.extent, 0.0..=10.0));
    }
    if let Some(occlusion) = ground.occlusion {
        checks.push(("ground.occlusion.strength", occlusion.strength, UNIT));
        checks.push(("ground.occlusion.falloff", occlusion.falloff, 0.001..=10.0));
        checks.push(("ground.occlusion.upward", occlusion.upward, UNIT));
    }
    if let Some(pool) = ground.pool {
        checks.push(("ground.pool.exposure", pool.exposure, 0.0..=100.0));
        checks.push(("ground.pool.strength", pool.strength, 0.0..=4.0));
        checks.push(("ground.pool.extent", pool.extent, 0.01..=10.0));
    }
    for (name, value, range) in checks {
        if !value.is_finite() || !range.contains(&value) {
            return Err(RenderError::Parse(format!("{name} outside {range:?}")));
        }
    }
    let light = ground.light.map_or(ground.color, |light| light.color);
    for (name, color) in [
        ("ground.color", ground.color),
        ("ground.light.color", light),
    ] {
        if !valid_color(color) {
            return Err(RenderError::Parse(format!("{name} channels outside 0..=1")));
        }
    }
    let [across, along, up] = ground.basis.map(glam::Vec3::from);
    if ![across, along, up]
        .iter()
        .all(|axis| (axis.length() - 1.0).abs() < 1e-4)
        || across.cross(along).distance(up) > 1e-4
    {
        return Err(RenderError::Parse(
            "ground.basis must be a right-handed orthonormal basis".into(),
        ));
    }
    Ok(())
}

/// The viewer's floor basis for the caller's up axis (`groundBasis`: z up
/// floors on x and y, y up on z and x, x up on y and z), in glTF world axes.
/// A negative up axis reverses `along`, so the basis stays right-handed.
fn ground_basis(world: &WorldTransform) -> [[f32; 3]; 3] {
    let up = world.caller_up;
    let index = up.abs().max_position();
    let across = glam::Vec3::AXES[(index + 1) % 3];
    let along = glam::Vec3::AXES[(index + 2) % 3] * up[index];
    [across, along, up].map(|axis| world.direction(axis).to_array())
}

fn resolve_ground(
    request: Option<&GroundRequest>,
    world: &WorldTransform,
) -> Result<Option<GroundOptions>, RenderError> {
    let ground = toggled(
        request,
        None,
        |object: &GroundObjectRequest, base: GroundOptions| GroundOptions {
            color: object.color.unwrap_or(base.color),
            shadow: toggled(
                object.shadow.as_ref(),
                base.shadow,
                |shadow, base: GroundShadow| GroundShadow {
                    opacity: shadow.opacity.unwrap_or(base.opacity),
                    gamma: shadow.gamma.unwrap_or(base.gamma),
                },
            ),
            contact: toggled(
                object.contact.as_ref(),
                base.contact,
                |contact, base: GroundContact| GroundContact {
                    opacity: contact.opacity.unwrap_or(base.opacity),
                },
            ),
            light: toggled(
                object.light.as_ref(),
                base.light,
                |light, base: GroundLight| GroundLight {
                    color: light.color.unwrap_or(base.color),
                    opacity: light.opacity.unwrap_or(base.opacity),
                    falloff: light.falloff.unwrap_or(base.falloff),
                    min_falloff: light.min_falloff.unwrap_or(base.min_falloff),
                    extent: light.extent.unwrap_or(base.extent),
                },
            ),
            occlusion: toggled(
                object.occlusion.as_ref(),
                base.occlusion,
                |occlusion, base: GroundOcclusion| GroundOcclusion {
                    strength: occlusion.strength.unwrap_or(base.strength),
                    falloff: occlusion.falloff.unwrap_or(base.falloff),
                    upward: occlusion.upward.unwrap_or(base.upward),
                },
            ),
            pool: toggled(object.pool.as_ref(), base.pool, |pool, base: GroundPool| {
                GroundPool {
                    exposure: pool.exposure.unwrap_or(base.exposure),
                    strength: pool.strength.unwrap_or(base.strength),
                    extent: pool.extent.unwrap_or(base.extent),
                }
            }),
            grounded: object.grounded.unwrap_or(base.grounded),
            floating: object.floating.unwrap_or(base.floating),
            horizon_fade: object.horizon_fade.unwrap_or(base.horizon_fade),
            basis: base.basis,
        },
    )
    .map(|ground| GroundOptions {
        basis: ground_basis(world),
        ..ground
    });
    ground.as_ref().map_or(Ok(()), validate_ground)?;
    Ok(ground)
}

const EMITTER_THRESHOLD_RANGE: std::ops::RangeInclusive<f32> = 0.0..=65504.0;
const BLOOM_STRENGTH_RANGE: std::ops::RangeInclusive<f32> = 0.0..=3.0;
const BLOOM_RADIUS_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;
/// Candela, three's physical convention; a billion lights any scene to white.
const POSITIONAL_INTENSITY_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0e9;
/// A spot's half angle in degrees: three clamps the cone below a hemisphere.
const SPOT_ANGLE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=90.0;
const SPOT_PENUMBRA_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;
/// three's `SpotLight` default angle, π/3.
const DEFAULT_SPOT_ANGLE: f32 = 60.0;
const EMITTER_LIGHT_GAIN_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1000.0;
const PATCH_DIRECTIONALITY_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;

/// The one light-source and bloom admission rule, shared by request
/// resolution and `RenderOptions` validation.
pub(crate) fn validate_emission(
    threshold: f32,
    bloom: Option<&Bloom>,
    lights: Option<&EmitterLights>,
) -> Result<(), RenderError> {
    let mut checks = vec![("emitters.threshold", threshold, EMITTER_THRESHOLD_RANGE)];
    if let Some(bloom) = bloom {
        checks.push(("bloom.strength", bloom.strength, BLOOM_STRENGTH_RANGE));
        checks.push(("bloom.radius", bloom.radius, BLOOM_RADIUS_RANGE));
    }
    if let Some(lights) = lights {
        checks.push((
            "emitters.lights.gain",
            lights.gain,
            EMITTER_LIGHT_GAIN_RANGE,
        ));
        checks.push((
            "emitters.lights.patchDirectionality",
            lights.patch_directionality,
            PATCH_DIRECTIONALITY_RANGE,
        ));
        if lights.max_lights as usize > MAX_POSITIONAL_LIGHTS {
            return Err(RenderError::Parse(format!(
                "emitters.lights.maxLights outside 0..={MAX_POSITIONAL_LIGHTS}"
            )));
        }
    }
    for (name, value, range) in checks {
        if !value.is_finite() || !range.contains(&value) {
            return Err(RenderError::Parse(format!("{name} outside {range:?}")));
        }
    }
    Ok(())
}

fn resolve_emission(
    emitters: Option<&EmittersRequest>,
    bloom: Option<&BloomRequest>,
) -> Result<(f32, Option<Bloom>, Option<EmitterLights>), RenderError> {
    let threshold = emitters
        .and_then(|emitters| emitters.threshold)
        .unwrap_or(crate::DEFAULT_EMITTER_THRESHOLD);
    let bloom = match bloom {
        None | Some(BloomRequest::Switch(false)) => None,
        Some(BloomRequest::Switch(true)) => Some(Bloom::default()),
        Some(BloomRequest::Object(object)) => {
            let fallback = Bloom::default();
            Some(Bloom {
                strength: object.strength.unwrap_or(fallback.strength),
                radius: object.radius.unwrap_or(fallback.radius),
            })
        }
    };
    let lights = match emitters.and_then(|emitters| emitters.lights.as_ref()) {
        None | Some(EmitterLightsRequest::Switch(false)) => None,
        Some(EmitterLightsRequest::Switch(true)) => Some(EmitterLights::default()),
        Some(EmitterLightsRequest::Object(object)) => {
            let fallback = EmitterLights::default();
            let max_lights = object.max_lights.map_or(Ok(fallback.max_lights), |count| {
                whole_count("emitters.lights.maxLights", count, MAX_POSITIONAL_LIGHTS)
            })?;
            Some(EmitterLights {
                gain: object.gain.unwrap_or(fallback.gain),
                max_lights,
                patch_directionality: object
                    .patch_directionality
                    .unwrap_or(fallback.patch_directionality),
            })
        }
    };
    validate_emission(threshold, bloom.as_ref(), lights.as_ref())?;
    Ok((threshold, bloom, lights))
}

/// A light's direction: finite and non-zero, kept unnormalized unless its
/// length overflows.
fn light_direction(direction: [f32; 3], name: &str) -> Result<glam::Vec3, RenderError> {
    if direction.iter().any(|axis| !axis.is_finite()) {
        return Err(RenderError::Parse(format!(
            "{name}.direction must be finite"
        )));
    }
    let mut direction = glam::Vec3::from(direction);
    if !direction.length().is_finite() {
        // Finite components whose length overflows: the same direction, scaled
        // down so it still normalizes.
        direction /= direction.abs().max_element();
    }
    if direction.length() < MIN_DIRECTION_LENGTH {
        return Err(RenderError::Parse(format!(
            "{name}.direction must be non-zero"
        )));
    }
    Ok(direction)
}

/// A whole number of things, from 0 to `max`, sent as a JSON number.
fn whole_count(name: &str, value: f32, max: usize) -> Result<u32, RenderError> {
    if value.fract() != 0.0 || !(0.0..=max as f32).contains(&value) {
        return Err(RenderError::Parse(format!(
            "{name} must be a whole number from 0 to {max}"
        )));
    }
    Ok(value as u32)
}

const AO_RADIUS_PIXELS_RANGE: std::ops::RangeInclusive<f32> = 1.0..=128.0;
const AO_INTENSITY_RANGE: std::ops::RangeInclusive<f32> = 0.0..=8.0;
const AO_DISTANCE_FALLOFF_RANGE: std::ops::RangeInclusive<f32> = 0.01..=1.0;
const AO_FALLOFF_END_RATIO_RANGE: std::ops::RangeInclusive<f32> = 0.1..=100.0;
const AO_FALLOFF_RANGE_RANGE: std::ops::RangeInclusive<f32> = 0.01..=1.0;
const AO_DENOISE_DEPTH_TOLERANCE_RANGE: std::ops::RangeInclusive<f32> = 0.01..=10.0;
const AO_SAMPLES_RANGE: std::ops::RangeInclusive<u32> = 1..=64;
const AO_RESOLUTION_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.25..=1.0;

/// The one AO admission rule, shared by request resolution and
/// `RenderOptions` validation. Each failure names its field.
pub(crate) fn validate_ao(ao: &AmbientOcclusion) -> Result<(), RenderError> {
    let mut checks = vec![
        ("intensity", ao.intensity, AO_INTENSITY_RANGE),
        (
            "distanceFalloff",
            ao.distance_falloff,
            AO_DISTANCE_FALLOFF_RANGE,
        ),
        (
            "falloffEndRatio",
            ao.falloff_end_ratio,
            AO_FALLOFF_END_RATIO_RANGE,
        ),
        ("falloffRange", ao.falloff_range, AO_FALLOFF_RANGE_RANGE),
        (
            "denoiseDepthTolerance",
            ao.denoise_depth_tolerance,
            AO_DENOISE_DEPTH_TOLERANCE_RANGE,
        ),
        (
            "resolutionScale",
            ao.resolution_scale,
            AO_RESOLUTION_SCALE_RANGE,
        ),
    ];
    if let Some(radius) = ao.radius_pixels {
        checks.insert(0, ("radiusPixels", radius, AO_RADIUS_PIXELS_RANGE));
    }
    for (name, value, range) in checks {
        if !value.is_finite() || !range.contains(&value) {
            return Err(RenderError::Parse(format!("ao.{name} outside {range:?}")));
        }
    }
    if !AO_SAMPLES_RANGE.contains(&ao.samples) {
        return Err(RenderError::Parse(format!(
            "ao.samples outside {AO_SAMPLES_RANGE:?}"
        )));
    }
    Ok(())
}

fn present_number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f32>, D::Error> {
    f32::deserialize(deserializer).map(Some)
}

/// A present field, so an explicit `null` is rejected rather than read as absent.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn present_ao<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<AoRequest>, D::Error> {
    AoRequest::deserialize(deserializer).map(Some)
}

/// Wrap a present field so an explicit `null` survives as `Some(None)`. Serde
/// only calls this for a field that is actually there, so an absent one still
/// lands on `Default` — `None` — and a plain `Option` would collapse the two.
fn present_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::deserialize(deserializer).map(Some)
}

/// Coordinate system of caller-authored spatial values and presentation.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorldRequest {
    // `Option<Option<_>>` separates an absent field (`None`, which defaults)
    // from an explicit JSON `null` (`Some(None)`, which is rejected), so
    // `{"up": null}` cannot silently take the default the TypeScript facade
    // rejects outright.
    #[serde(default, deserialize_with = "present_option")]
    up: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_option")]
    forward: Option<Option<String>>,
    unit: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct WorldTransform {
    rotation: glam::Mat3,
    meters_per_unit: f32,
    axes: [[f32; 3]; 3],
    caller_up: glam::Vec3,
    caller_forward: glam::Vec3,
}

/// Orbit of the default fit camera, in the declared world's own basis:
/// azimuth swings from `world.forward` toward the caller's right, elevation
/// rises above the caller's horizontal plane. Degrees, and `f64` so the
/// resolved direction is the correctly rounded `f32` on every target.
const DEFAULT_FIT_AZIMUTH_DEG: f64 = 45.0;
const DEFAULT_FIT_ELEVATION_DEG: f64 = 30.0;

impl WorldTransform {
    fn point(self, value: glam::Vec3) -> glam::Vec3 {
        self.rotation * value * self.meters_per_unit
    }

    fn direction(self, value: glam::Vec3) -> glam::Vec3 {
        self.rotation * value
    }

    fn length(self, value: f32) -> f32 {
        value * self.meters_per_unit
    }

    /// The default fit direction, built from the orbit above in the declared
    /// basis rather than substituted as a literal, so an omitted `direction`
    /// frames the same picture in every world. Elevation used to drift with
    /// the declaration — about 37.8 degrees for a Z-up world. The glTF default
    /// world still resolves to the historic `[0.612_372_46, 0.5, 0.612_372_46]`
    /// bit for bit: `rotation` is a signed axis permutation, so the multiply
    /// only moves and negates exact components.
    fn default_fit_direction(self) -> glam::Vec3 {
        let (azimuth, elevation) = (
            DEFAULT_FIT_AZIMUTH_DEG.to_radians(),
            DEFAULT_FIT_ELEVATION_DEG.to_radians(),
        );
        let right = self.caller_up.cross(self.caller_forward);
        self.direction(
            (elevation.cos() * azimuth.cos()) as f32 * self.caller_forward
                + (elevation.cos() * azimuth.sin()) as f32 * right
                + elevation.sin() as f32 * self.caller_up,
        )
    }
}

impl<'de> Deserialize<'de> for LightingRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Untagged serde collapses every arm's failure into "did not match any
        // variant", which hides a typo like `colour`. Branching on the JSON
        // shape first keeps serde's own field-level message.
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::String(name) = value {
            return Ok(Self::Preset(name));
        }
        LightingRigRequest::deserialize(value)
            .map(|rig| Self::Rig(Box::new(rig)))
            .map_err(de::Error::custom)
    }
}

/// Wire shape for one image. `format` is optional here only so an absent one
/// is reported as the caller mistake it is (`format is required`) rather than
/// as a serde field error; every request is rejected without one.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct RenderRequest {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<String>,
    pub quality: Option<f32>,
    pub world: Option<WorldRequest>,
    pub camera: Option<CameraRequest>,
    pub line_width: Option<f32>,
    pub surfaces: Option<bool>,
    pub lines: Option<bool>,
    pub visible_primitives: Option<Vec<PrimitiveRefRequest>>,
    pub sections: Option<SectionsRequest>,
    #[serde(default, deserialize_with = "present")]
    pub background: Option<BackgroundRequest>,
    pub line_color: Option<[f32; 4]>,
    pub label: Option<String>,
    pub axes: Option<bool>,
    pub scale_bar: Option<bool>,
    pub lighting: Option<LightingRequest>,
    #[serde(default, deserialize_with = "present_ao")]
    pub ao: Option<AoRequest>,
    pub tone_mapping: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub emitters: Option<EmittersRequest>,
    #[serde(default, deserialize_with = "present")]
    pub bloom: Option<BloomRequest>,
    #[serde(default, deserialize_with = "present")]
    pub ground: Option<GroundRequest>,
}

/// Wire shape for one identified camera in a batch: camera identity plus
/// optional per-view output overrides defaulting to the shared values.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenderImageViewRequest {
    pub id: String,
    pub visible_primitives: Option<Vec<PrimitiveRefRequest>>,
    pub label: Option<String>,
    pub camera: Option<CameraRequest>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<String>,
    pub quality: Option<f32>,
}

/// Wire shape for ordered multi-image rendering.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct RenderImagesRequest {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<String>,
    pub quality: Option<f32>,
    pub world: Option<WorldRequest>,
    pub line_width: Option<f32>,
    pub surfaces: Option<bool>,
    pub lines: Option<bool>,
    pub visible_primitives: Option<Vec<PrimitiveRefRequest>>,
    pub sections: Option<SectionsRequest>,
    #[serde(default, deserialize_with = "present")]
    pub background: Option<BackgroundRequest>,
    pub line_color: Option<[f32; 4]>,
    pub axes: Option<bool>,
    pub scale_bar: Option<bool>,
    pub lighting: Option<LightingRequest>,
    #[serde(default, deserialize_with = "present_ao")]
    pub ao: Option<AoRequest>,
    pub tone_mapping: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub emitters: Option<EmittersRequest>,
    #[serde(default, deserialize_with = "present")]
    pub bloom: Option<BloomRequest>,
    #[serde(default, deserialize_with = "present")]
    pub ground: Option<GroundRequest>,
    pub timings: Option<bool>,
    pub views: Vec<RenderImageViewRequest>,
}

/// Resolved camera view. IDs are carried so failures can name the view; the
/// output overrides are `None` when the shared values apply.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderView {
    pub id: String,
    /// Per-view source primitive instances; `None` inherits the shared selection.
    pub visible_primitives: Option<Vec<PrimitiveRef>>,
    pub label: Option<String>,
    pub camera: RenderCamera,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<ImageFormat>,
}

/// Wire shape for `createRenderer` options.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct CreateRendererRequest {
    pub power_preference: Option<String>,
}

impl CreateRendererRequest {
    pub fn from_json(json: Option<&str>) -> Result<Self, RenderError> {
        match json {
            None => Ok(Self::default()),
            Some(json) => serde_json::from_str(json)
                .map_err(|error| RenderError::Parse(format!("options: {error}"))),
        }
    }

    pub fn resolve(&self) -> Result<wgpu::PowerPreference, RenderError> {
        match self.power_preference.as_deref() {
            None | Some("high-performance") => Ok(wgpu::PowerPreference::HighPerformance),
            Some("low-power") => Ok(wgpu::PowerPreference::LowPower),
            Some(other) => Err(RenderError::Parse(format!(
                "powerPreference {other:?} not high-performance/low-power"
            ))),
        }
    }
}

struct CommonRequest<'a> {
    width: Option<u32>,
    height: Option<u32>,
    camera: Option<&'a CameraRequest>,
    world: Option<&'a WorldRequest>,
    line_width: Option<f32>,
    surfaces: Option<bool>,
    lines: Option<bool>,
    visible_primitives: Option<&'a [PrimitiveRefRequest]>,
    sections: Option<&'a SectionsRequest>,
    background: Option<&'a BackgroundRequest>,
    line_color: Option<[f32; 4]>,
    axes: Option<bool>,
    /// Whether the shared width/height must clear the annotated minimum. Only
    /// a singular request renders at them; a batch renders at each view's
    /// effective size, which the per-view rule checks instead.
    annotated: bool,
    scale_bar: Option<bool>,
    lighting: Option<&'a LightingRequest>,
    ao: Option<&'a AoRequest>,
    tone_mapping: Option<&'a str>,
    emitters: Option<&'a EmittersRequest>,
    bloom: Option<&'a BloomRequest>,
    ground: Option<&'a GroundRequest>,
}

impl RenderRequest {
    pub fn from_json(json: &str) -> Result<Self, RenderError> {
        parse_render_options(json)
    }

    pub fn resolve(&self) -> Result<(RenderOptions, ImageFormat), RenderError> {
        let options = self.resolve_options()?;
        let (_, format) = resolve_required_format(self.format.as_deref(), self.quality)?;
        Ok((options, format))
    }

    /// The camera and annotation settings alone, with no encoder chosen yet.
    pub fn resolve_options(&self) -> Result<RenderOptions, RenderError> {
        let (mut options, _) = resolve_common(self.common())?;
        validate_optional_label(self.label.as_deref(), "label")?;
        options.label.clone_from(&self.label);
        Ok(options)
    }

    fn common(&self) -> CommonRequest<'_> {
        CommonRequest {
            width: self.width,
            height: self.height,
            camera: self.camera.as_ref(),
            world: self.world.as_ref(),
            line_width: self.line_width,
            surfaces: self.surfaces,
            lines: self.lines,
            visible_primitives: self.visible_primitives.as_deref(),
            sections: self.sections.as_ref(),
            background: self.background.as_ref(),
            line_color: self.line_color,
            axes: self.axes,
            annotated: self.axes.unwrap_or(false)
                || self.scale_bar.unwrap_or(false)
                || self.label.is_some(),
            scale_bar: self.scale_bar,
            lighting: self.lighting.as_ref(),
            ao: self.ao.as_ref(),
            tone_mapping: self.tone_mapping.as_deref(),
            emitters: self.emitters.as_ref(),
            bloom: self.bloom.as_ref(),
            ground: self.ground.as_ref(),
        }
    }
}

impl RenderImagesRequest {
    pub fn from_json(json: &str) -> Result<Self, RenderError> {
        parse_render_options(json)
    }

    pub fn resolve(
        &self,
    ) -> Result<(RenderOptions, ImageFormat, Vec<RenderView>, bool), RenderError> {
        let (options, world) = resolve_common(self.common())?;
        let (shared_format_name, format) =
            resolve_required_format(self.format.as_deref(), self.quality)?;
        if self.views.is_empty() {
            return Err(RenderError::Parse(
                "views must contain at least one view".into(),
            ));
        }
        let shared_annotated = options.axes || options.scale_bar;
        let mut ids = HashSet::with_capacity(self.views.len());
        let mut views = Vec::with_capacity(self.views.len());
        for (index, view) in self.views.iter().enumerate() {
            if !valid_view_id(&view.id) {
                return Err(RenderError::Parse(format!(
                    "views[{index}].id must match [A-Za-z0-9][A-Za-z0-9_-]{{0,63}}"
                )));
            }
            if !ids.insert(view.id.as_str()) {
                return Err(RenderError::Parse(format!(
                    "views contains duplicate id {:?}",
                    view.id
                )));
            }
            let camera = resolve_camera(view.camera.as_ref(), world)
                .map_err(|error| RenderError::Parse(format!("views[{index}].camera: {error}")))?;
            for (name, value) in [("width", view.width), ("height", view.height)] {
                if let Some(value) = value
                    && !(MIN_DIMENSION..=MAX_DIMENSION).contains(&value)
                {
                    return Err(RenderError::Parse(format!(
                        "views[{index}].{name} {value} outside {MIN_DIMENSION}..={MAX_DIMENSION}"
                    )));
                }
            }
            if (shared_annotated || view.label.is_some())
                && (view.width.unwrap_or(options.width) < ANNOTATED_MIN_DIMENSION
                    || view.height.unwrap_or(options.height) < ANNOTATED_MIN_DIMENSION)
            {
                return Err(RenderError::Parse(format!(
                    "views[{index}]: annotated images must be at least {ANNOTATED_MIN_DIMENSION}x{ANNOTATED_MIN_DIMENSION}"
                )));
            }
            if let Some(quality) = view.quality
                && (!quality.is_finite() || !(0.0..=1.0).contains(&quality))
            {
                return Err(RenderError::Parse(format!(
                    "views[{index}].quality {quality} outside 0..=1"
                )));
            }
            // A per-view format or quality resolves against the same defaults
            // and lossless-only-at-exactly-1 rule as the shared pair.
            let view_format = if view.format.is_some() || view.quality.is_some() {
                let name = view.format.as_deref().unwrap_or(shared_format_name);
                Some(
                    resolve_format(name, view.quality.or(self.quality))
                        .map_err(|error| RenderError::Parse(format!("views[{index}]: {error}")))?,
                )
            } else {
                None
            };
            validate_optional_label(view.label.as_deref(), &format!("views[{index}].label"))?;
            views.push(RenderView {
                id: view.id.clone(),
                visible_primitives: view.visible_primitives.as_ref().map(|refs| {
                    refs.iter()
                        .map(|r| PrimitiveRef {
                            node_index: r.node_index,
                            mesh_index: r.mesh_index,
                            primitive_index: r.primitive_index,
                        })
                        .collect()
                }),
                label: view.label.clone(),
                camera,
                width: view.width,
                height: view.height,
                format: view_format,
            });
        }
        Ok((options, format, views, self.timings.unwrap_or(false)))
    }

    fn common(&self) -> CommonRequest<'_> {
        CommonRequest {
            width: self.width,
            height: self.height,
            camera: None,
            world: self.world.as_ref(),
            line_width: self.line_width,
            surfaces: self.surfaces,
            lines: self.lines,
            visible_primitives: self.visible_primitives.as_deref(),
            sections: self.sections.as_ref(),
            background: self.background.as_ref(),
            line_color: self.line_color,
            axes: self.axes,
            annotated: false,
            scale_bar: self.scale_bar,
            lighting: self.lighting.as_ref(),
            ao: self.ao.as_ref(),
            tone_mapping: self.tone_mapping.as_deref(),
            emitters: self.emitters.as_ref(),
            bloom: self.bloom.as_ref(),
            ground: self.ground.as_ref(),
        }
    }
}

fn parse_render_options<T: DeserializeOwned>(json: &str) -> Result<T, RenderError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|error| RenderError::Parse(format!("options: {error}")))?;
    reject_legacy_camera_keys(&value)?;
    serde_json::from_value(value).map_err(|error| RenderError::Parse(format!("options: {error}")))
}

fn reject_legacy_camera_keys(value: &serde_json::Value) -> Result<(), RenderError> {
    const REMOVED: [&str; 5] = ["phi", "theta", "up", "projection", "margin"];
    let reject = |object: &serde_json::Map<String, serde_json::Value>, path: &str| {
        for key in REMOVED {
            if object.contains_key(key) {
                return Err(RenderError::Parse(format!(
                    "{path}.{key} was removed; use {path}.camera with framing, Cartesian vectors, and a nested projection"
                )));
            }
        }
        Ok(())
    };
    let Some(root) = value.as_object() else {
        return Err(RenderError::Parse("options must be an object".into()));
    };
    reject(root, "options")?;
    if let Some(views) = root.get("views").and_then(serde_json::Value::as_array) {
        for (index, view) in views.iter().enumerate() {
            let Some(view) = view.as_object() else {
                continue;
            };
            reject(view, &format!("views[{index}]"))?;
        }
    }
    Ok(())
}

fn resolve_common(
    request: CommonRequest<'_>,
) -> Result<(RenderOptions, WorldTransform), RenderError> {
    let defaults = RenderOptions::default();
    let world = resolve_world(request.world)?;
    let width = request.width.unwrap_or(defaults.width);
    let height = request.height.unwrap_or(defaults.height);
    if !(MIN_DIMENSION..=MAX_DIMENSION).contains(&width)
        || !(MIN_DIMENSION..=MAX_DIMENSION).contains(&height)
    {
        return Err(RenderError::Parse(format!(
            "dimensions {width}x{height} outside {MIN_DIMENSION}..={MAX_DIMENSION}"
        )));
    }
    let axes = request.axes.unwrap_or(false);
    let scale_bar = request.scale_bar.unwrap_or(false);
    if request.annotated && (width < ANNOTATED_MIN_DIMENSION || height < ANNOTATED_MIN_DIMENSION) {
        return Err(RenderError::Parse(format!(
            "annotated images must be at least {ANNOTATED_MIN_DIMENSION}x{ANNOTATED_MIN_DIMENSION}"
        )));
    }

    let camera = resolve_camera(request.camera, world).map_err(RenderError::Parse)?;
    let line_width = request.line_width.unwrap_or(defaults.line_width);
    if !line_width.is_finite() || !LINE_WIDTH_RANGE.contains(&line_width) {
        return Err(RenderError::Parse(format!(
            "lineWidth {line_width} outside {}..={}",
            LINE_WIDTH_RANGE.start(),
            LINE_WIDTH_RANGE.end()
        )));
    }
    let (background, background_gradient) = resolve_background(request.background)?;
    for (name, color) in [
        ("background", background),
        ("lineColor", request.line_color),
    ] {
        if let Some(color) = color
            && !valid_color(color)
        {
            return Err(RenderError::Parse(format!("{name} channels outside 0..=1")));
        }
    }

    let lighting = resolve_lighting(request.lighting, world)?;
    let ao = request
        .ao
        .map(|ao| {
            let fallback = AmbientOcclusion::default();
            let samples = match ao.samples {
                None => fallback.samples,
                Some(samples) if samples.is_finite() && samples.fract() == 0.0 => {
                    if !(*AO_SAMPLES_RANGE.start() as f32..=*AO_SAMPLES_RANGE.end() as f32)
                        .contains(&samples)
                    {
                        return Err(RenderError::Parse(format!(
                            "ao.samples outside {AO_SAMPLES_RANGE:?}"
                        )));
                    }
                    samples as u32
                }
                Some(_) => {
                    return Err(RenderError::Parse("ao.samples must be an integer".into()));
                }
            };
            let resolved = AmbientOcclusion {
                radius_pixels: ao.radius_pixels,
                intensity: ao.intensity.unwrap_or(fallback.intensity),
                distance_falloff: ao.distance_falloff.unwrap_or(fallback.distance_falloff),
                falloff_end_ratio: ao.falloff_end_ratio.unwrap_or(fallback.falloff_end_ratio),
                falloff_range: ao.falloff_range.unwrap_or(fallback.falloff_range),
                denoise_depth_tolerance: ao
                    .denoise_depth_tolerance
                    .unwrap_or(fallback.denoise_depth_tolerance),
                samples,
                resolution_scale: ao.resolution_scale.unwrap_or(fallback.resolution_scale),
            };
            validate_ao(&resolved)?;
            Ok(resolved)
        })
        .transpose()?
        .or(defaults.ao);
    let tone_mapping = match request.tone_mapping {
        None | Some("neutral") => ToneMapping::Neutral,
        Some("aces") => ToneMapping::Aces,
        Some("linear") => ToneMapping::Linear,
        Some("none") => ToneMapping::None,
        Some(other) => {
            return Err(RenderError::Parse(format!(
                "toneMapping {other:?} not neutral/aces/linear/none"
            )));
        }
    };
    let visible_primitives = request
        .visible_primitives
        .map(|primitives| {
            let mut seen = HashSet::with_capacity(primitives.len());
            primitives
                .iter()
                .enumerate()
                .map(|(index, primitive)| {
                    if !seen.insert(*primitive) {
                        return Err(RenderError::Parse(format!(
                            "visiblePrimitives[{index}] duplicates an earlier primitive reference"
                        )));
                    }
                    Ok(PrimitiveRef {
                        node_index: primitive.node_index,
                        mesh_index: primitive.mesh_index,
                        primitive_index: primitive.primitive_index,
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    let sections = request
        .sections
        .map(|sections| {
            if sections.planes.is_empty() || sections.planes.len() > MAX_SECTION_PLANES {
                return Err(RenderError::Parse(format!(
                    "sections.planes must contain between 1 and {MAX_SECTION_PLANES} planes"
                )));
            }
            let planes = sections
                .planes
                .iter()
                .enumerate()
                .map(|(index, plane)| {
                    let point = world.point(
                        finite_vector(
                            plane.point,
                            &format!("sections.planes[{index}].point"),
                            true,
                        )
                        .map_err(RenderError::Parse)?,
                    );
                    let normal = world.direction(
                        normalized_direction(
                            plane.normal,
                            &format!("sections.planes[{index}].normal"),
                        )
                        .map_err(RenderError::Parse)?,
                    );
                    Ok(SectionPlane {
                        point: point.to_array(),
                        normal: normal.to_array(),
                    })
                })
                .collect::<Result<Vec<_>, RenderError>>()?;
            Ok(Sections {
                planes,
                clip_surfaces: sections.clip_surfaces.unwrap_or(true),
                clip_lines: sections.clip_lines.unwrap_or(true),
            })
        })
        .transpose()?;

    let (emitter_threshold, bloom, emitter_lights) =
        resolve_emission(request.emitters, request.bloom)?;
    let ground = resolve_ground(request.ground, &world)?;
    Ok((
        RenderOptions {
            width,
            height,
            camera,
            line_width,
            surfaces: request.surfaces.unwrap_or(true),
            lines: request.lines.unwrap_or(true),
            visible_primitives,
            sections,
            background,
            background_gradient,
            line_color: request.line_color,
            axes,
            scale_bar,
            lighting,
            ao,
            tone_mapping,
            emitter_threshold,
            emitter_lights,
            bloom,
            world_axes: world.axes,
            ground,
            ..defaults
        },
        world,
    ))
}

fn signed_axis(value: &str, name: &str) -> Result<(usize, glam::Vec3), RenderError> {
    let (index, vector) = match value {
        "+x" => (0, glam::Vec3::X),
        "-x" => (0, glam::Vec3::NEG_X),
        "+y" => (1, glam::Vec3::Y),
        "-y" => (1, glam::Vec3::NEG_Y),
        "+z" => (2, glam::Vec3::Z),
        "-z" => (2, glam::Vec3::NEG_Z),
        other => {
            return Err(RenderError::Parse(format!(
                "{name} {other:?} not +x/-x/+y/-y/+z/-z"
            )));
        }
    };
    Ok((index, vector))
}

/// Flatten one declared axis field: absent stays absent, an explicit `null` is
/// an error rather than a silent fall back to the default.
fn declared_axis<'a>(
    field: Option<&'a Option<String>>,
    name: &str,
) -> Result<Option<&'a str>, RenderError> {
    match field {
        None => Ok(None),
        Some(None) => Err(RenderError::Parse(format!("{name} must not be null"))),
        Some(Some(value)) => Ok(Some(value.as_str())),
    }
}

fn resolve_world(request: Option<&WorldRequest>) -> Result<WorldTransform, RenderError> {
    let up_declared = declared_axis(request.and_then(|world| world.up.as_ref()), "world.up")?;
    let forward_declared = declared_axis(
        request.and_then(|world| world.forward.as_ref()),
        "world.forward",
    )?;
    if up_declared.is_some() != forward_declared.is_some() {
        return Err(RenderError::Parse(
            "world.up and world.forward must be provided together".into(),
        ));
    }
    let up_name = up_declared.unwrap_or("+y");
    let forward_name = forward_declared.unwrap_or("+z");
    let (up_index, up) = signed_axis(up_name, "world.up")?;
    let (forward_index, forward) = signed_axis(forward_name, "world.forward")?;
    if up_index == forward_index {
        return Err(RenderError::Parse(
            "world.up and world.forward must name different axes".into(),
        ));
    }
    let caller_basis = glam::Mat3::from_cols(up.cross(forward), up, forward);
    let rotation = caller_basis.transpose();
    let meters_per_unit = match request.and_then(|world| world.unit.as_deref()) {
        None | Some("meter") => 1.0,
        Some("millimeter") => 0.001,
        Some(other) => {
            return Err(RenderError::Parse(format!(
                "world.unit {other:?} not meter/millimeter"
            )));
        }
    };
    Ok(WorldTransform {
        rotation,
        meters_per_unit,
        axes: [
            (rotation * glam::Vec3::X).to_array(),
            (rotation * glam::Vec3::Y).to_array(),
            (rotation * glam::Vec3::Z).to_array(),
        ],
        caller_up: up,
        caller_forward: forward,
    })
}

fn finite_vector(value: [f32; 3], name: &str, allow_zero: bool) -> Result<glam::Vec3, String> {
    let vector = glam::Vec3::from(value);
    if !vector.is_finite() {
        return Err(format!("{name} must contain three finite numbers"));
    }
    if !allow_zero && vector.length() < MIN_DIRECTION_LENGTH {
        return Err(format!("{name} must not be zero length"));
    }
    Ok(vector)
}

fn normalized_direction(value: [f32; 3], name: &str) -> Result<glam::Vec3, String> {
    finite_vector(value, name, false).map(glam::Vec3::normalize)
}

fn collinear(left: glam::Vec3, right: glam::Vec3) -> bool {
    left.cross(right).length() < MIN_DIRECTION_LENGTH
}

/// Screen-up for a view, substituting a declared-world axis where the
/// requested `up` is collinear with `direction` and so names no roll.
///
/// The substitute is `world.forward`, falling back to `world.up` for the one
/// family of views `world.forward` cannot serve: those running along
/// `world.forward` itself. Those two exhaust the degeneracy, because the two
/// axes are orthogonal — a direction collinear with one is perpendicular to
/// the other — so the caller's right axis is never reached and is not offered.
/// Both vectors are unit length, and the substitution reads only the declared
/// world, so one request always resolves to one basis.
fn resolved_up(direction: glam::Vec3, up: glam::Vec3, world: WorldTransform) -> glam::Vec3 {
    if !collinear(direction, up) {
        return up;
    }
    let forward = world.direction(world.caller_forward);
    if collinear(direction, forward) {
        return world.direction(world.caller_up);
    }
    forward
}

fn resolve_vertical_field_of_view(value: Option<f32>) -> Result<f32, String> {
    let value = value.unwrap_or(45.0);
    if !value.is_finite() || !FIELD_OF_VIEW_RANGE.contains(&value) {
        return Err(format!(
            "verticalFieldOfView {value} outside {}..={}",
            FIELD_OF_VIEW_RANGE.start(),
            FIELD_OF_VIEW_RANGE.end()
        ));
    }
    Ok(value)
}

fn zoom(value: Option<f32>) -> Result<f32, String> {
    let value = value.unwrap_or(1.0);
    if !value.is_finite() || !ZOOM_RANGE.contains(&value) {
        return Err(format!(
            "zoom {value} outside {}..={}",
            ZOOM_RANGE.start(),
            ZOOM_RANGE.end()
        ));
    }
    Ok(value)
}

fn resolve_fit_projection(
    request: Option<&FitProjectionRequest>,
) -> Result<CameraProjection, String> {
    match request {
        None => Ok(CameraProjection::Perspective {
            vertical_field_of_view_deg: 45.0,
            zoom: 1.0,
        }),
        Some(FitProjectionRequest::Perspective {
            vertical_field_of_view,
        }) => Ok(CameraProjection::Perspective {
            vertical_field_of_view_deg: resolve_vertical_field_of_view(*vertical_field_of_view)?,
            zoom: 1.0,
        }),
        Some(FitProjectionRequest::Orthographic) => Ok(CameraProjection::Orthographic {
            vertical_span: None,
            zoom: 1.0,
        }),
    }
}

fn resolve_fixed_projection(
    request: Option<&FixedProjectionRequest>,
    world: WorldTransform,
) -> Result<CameraProjection, String> {
    match request {
        None => Ok(CameraProjection::Perspective {
            vertical_field_of_view_deg: 45.0,
            zoom: 1.0,
        }),
        Some(FixedProjectionRequest::Perspective {
            vertical_field_of_view,
            zoom: requested_zoom,
        }) => Ok(CameraProjection::Perspective {
            vertical_field_of_view_deg: resolve_vertical_field_of_view(*vertical_field_of_view)?,
            zoom: zoom(*requested_zoom)?,
        }),
        Some(FixedProjectionRequest::Orthographic {
            vertical_span,
            zoom: requested_zoom,
        }) => {
            if !vertical_span.is_finite() || *vertical_span <= 0.0 {
                return Err(format!(
                    "verticalSpan {vertical_span} must be greater than 0"
                ));
            }
            Ok(CameraProjection::Orthographic {
                vertical_span: Some(world.length(*vertical_span)),
                zoom: zoom(*requested_zoom)?,
            })
        }
    }
}

fn resolve_camera(
    request: Option<&CameraRequest>,
    world: WorldTransform,
) -> Result<RenderCamera, String> {
    let Some(request) = request else {
        return resolve_camera(
            Some(&CameraRequest::Fit {
                direction: None,
                up: None,
                margin: None,
                projection: None,
            }),
            world,
        );
    };
    match request {
        CameraRequest::Fit {
            direction,
            up,
            margin,
            projection,
        } => {
            let direction = match direction {
                Some(direction) => world.direction(normalized_direction(*direction, "direction")?),
                None => world.default_fit_direction(),
            };
            let up = resolved_up(
                direction,
                world.direction(match up {
                    Some(up) => normalized_direction(*up, "up")?,
                    None => world.caller_up,
                }),
                world,
            );
            let margin = margin.unwrap_or(0.1);
            if !margin.is_finite() || !(0.0..=0.5).contains(&margin) {
                return Err(format!("margin {margin} outside 0..=0.5"));
            }
            Ok(RenderCamera::Fit {
                direction: direction.to_array(),
                up: up.to_array(),
                padding_factor: 1.0 - margin,
                projection: resolve_fit_projection(projection.as_ref())?,
            })
        }
        CameraRequest::Fixed {
            position,
            target,
            up,
            projection,
            clipping,
        } => {
            let position = world.point(finite_vector(*position, "position", true)?);
            let target = world.point(finite_vector(*target, "target", true)?);
            let direction = position - target;
            if direction.length() < MIN_DIRECTION_LENGTH {
                return Err("position and target must not coincide".into());
            }
            let up = resolved_up(
                direction.normalize(),
                world.direction(normalized_direction(*up, "up")?),
                world,
            );
            let clipping = clipping
                .as_ref()
                .map(|clipping| {
                    if !clipping.near.is_finite()
                        || !clipping.far.is_finite()
                        || clipping.near <= 0.0
                        || clipping.far <= clipping.near
                    {
                        return Err("clipping requires finite 0 < near < far".to_owned());
                    }
                    Ok(ClipPlanes {
                        near: world.length(clipping.near),
                        far: world.length(clipping.far),
                    })
                })
                .transpose()?;
            Ok(RenderCamera::Fixed {
                position: position.to_array(),
                target: target.to_array(),
                up: up.to_array(),
                projection: resolve_fixed_projection(projection.as_ref(), world)?,
                clipping,
            })
        }
    }
}

/// Resolve the request's own format name and encoder settings. `format` is
/// required on the wire — the TS façade makes it mandatory so a better default
/// can be adopted later without an API break, which leaves no honest default
/// to fall back to here. The name is handed back so a batch can resolve its
/// per-view overrides against it.
fn resolve_required_format(
    name: Option<&str>,
    quality: Option<f32>,
) -> Result<(&str, ImageFormat), RenderError> {
    let name = name.ok_or_else(|| RenderError::Parse("format is required".into()))?;
    let format = resolve_format(name, quality).map_err(RenderError::Parse)?;
    Ok((name, format))
}

/// Resolve a format name plus 0..=1 quality into the output format, applying
/// the per-format quality default and the lossless-only-at-exactly-1 WebP
/// rule. WebP defaults to 1 (lossless, matching earlier lossless-only
/// releases); JPEG keeps 0.92. PNG and raw ignore quality entirely.
fn resolve_format(name: &str, quality: Option<f32>) -> Result<ImageFormat, String> {
    let default_quality = if name == "webp" { 1.0 } else { 0.92 };
    let quality = quality.unwrap_or(default_quality);
    if !quality.is_finite() || !(0.0..=1.0).contains(&quality) {
        return Err(format!("quality {quality} outside 0..=1"));
    }
    // Only an exact quality of 1 selects lossless WebP: rounding alone would
    // send 0.995..1.0 to 100, silently breaking the "below 1 is lossy"
    // contract.
    let encoder_quality = match (quality * 100.0).round() as u8 {
        100 if quality < 1.0 => 99,
        rounded => rounded,
    };
    ImageFormat::from_name(name, encoder_quality)
        .map_err(|_| format!("format {name:?} not png/webp/jpeg/jpg/raw"))
}

/// `'studio'`, omitted, and the studio values spelled out all resolve to the
/// same rig. Every omitted field inherits the preset, except that an explicit
/// `lights` array without a `headlamp` replaces the studio's headlamp too.
fn resolve_lighting(
    request: Option<&LightingRequest>,
    world: WorldTransform,
) -> Result<ResolvedLighting, RenderError> {
    let studio = ResolvedLighting::studio();
    let rig = match request {
        None => return Ok(studio),
        Some(LightingRequest::Preset(name)) if name == "studio" => return Ok(studio),
        Some(LightingRequest::Preset(other)) => {
            return Err(RenderError::Parse(format!("lighting {other:?} not studio")));
        }
        Some(LightingRequest::Rig(rig)) => rig,
    };

    let headlamp = match (&rig.headlamp, &rig.lights) {
        (Some(request), _) => resolve_headlamp(request)?,
        (None, Some(_)) => None,
        (None, None) => studio.headlamp,
    };
    let requested = rig.lights.as_deref().unwrap_or_default();
    let directional = requested
        .iter()
        .filter(|light| matches!(light, LightRequest::Directional(_)))
        .count();
    let capacity = MAX_LIGHTS - usize::from(headlamp.is_some());
    if directional > capacity {
        let beside = if headlamp.is_some() {
            " beside the headlamp"
        } else {
            ""
        };
        return Err(RenderError::Parse(format!(
            "lighting.lights: at most {capacity} lights{beside}, received {directional}"
        )));
    }
    if requested.len() - directional > MAX_POSITIONAL_LIGHTS {
        return Err(RenderError::Parse(format!(
            "lighting.lights: at most {MAX_POSITIONAL_LIGHTS} point and spot lights, received {}",
            requested.len() - directional
        )));
    }
    let in_world = matches!(rig.space.as_deref(), Some("world"));
    let to_space = |direction: glam::Vec3| {
        if in_world {
            world.direction(direction)
        } else {
            direction
        }
    };
    let mut lights = Vec::with_capacity(directional);
    let mut positional = Vec::with_capacity(requested.len() - directional);
    for (index, light) in requested.iter().enumerate() {
        let name = format!("lighting.lights[{index}]");
        let direction = match light {
            LightRequest::Directional(light) => light_direction(light.direction, &name)?,
            _ => glam::Vec3::ZERO,
        };
        let (color, intensity) = match light {
            LightRequest::Directional(light) => (light.color, None),
            LightRequest::Point(light) => (light.color, Some(light.intensity)),
            LightRequest::Spot(light) => (light.color, Some(light.intensity)),
        };
        if color
            .iter()
            .any(|channel| !channel.is_finite() || !(0.0..=MAX_LIGHT_COLOR).contains(channel))
        {
            return Err(RenderError::Parse(format!(
                "{name}.color channels outside 0..={MAX_LIGHT_COLOR}"
            )));
        }
        let position = match light {
            LightRequest::Directional(_) => {
                lights.push(ResolvedLight {
                    direction: to_space(direction).to_array(),
                    color,
                });
                continue;
            }
            LightRequest::Point(light) => light.position,
            LightRequest::Spot(light) => light.position,
        };
        let position = finite_vector(position, &format!("{name}.position"), true)
            .map_err(RenderError::Parse)?;
        let position = if in_world {
            world.point(position)
        } else {
            position * world.length(1.0)
        };
        let intensity = intensity.unwrap_or_default();
        check_range(
            intensity,
            &format!("{name}.intensity"),
            &POSITIONAL_INTENSITY_RANGE,
        )?;
        let spot = match light {
            LightRequest::Spot(light) => {
                let direction = light_direction(light.direction, &name)?;
                let angle_degrees = light.angle.unwrap_or(DEFAULT_SPOT_ANGLE);
                check_range(angle_degrees, &format!("{name}.angle"), &SPOT_ANGLE_RANGE)?;
                let penumbra = light.penumbra.unwrap_or(0.0);
                check_range(penumbra, &format!("{name}.penumbra"), &SPOT_PENUMBRA_RANGE)?;
                Some(SpotCone {
                    direction: to_space(direction).to_array(),
                    angle_degrees,
                    penumbra,
                })
            }
            _ => None,
        };
        positional.push(PositionalLight {
            position: position.to_array(),
            color,
            intensity,
            spot,
        });
    }

    let ambient = rig.ambient.unwrap_or(studio.ambient);
    if !ambient.is_finite() || !(0.0..=MAX_AMBIENT).contains(&ambient) {
        return Err(RenderError::Parse(format!(
            "lighting.ambient {ambient} outside 0..={MAX_AMBIENT}"
        )));
    }
    let exposure = rig.exposure.unwrap_or(studio.exposure);
    if !exposure.is_finite() || !EXPOSURE_RANGE.contains(&exposure) {
        return Err(RenderError::Parse(format!(
            "lighting.exposure {exposure} outside {}..={}",
            EXPOSURE_RANGE.start(),
            EXPOSURE_RANGE.end()
        )));
    }
    let (environment, environment_source, environment_intensity) = match rig.environment.as_ref() {
        None => (true, EnvironmentSource::Room, studio.environment_intensity),
        Some(EnvironmentRequest::Named(name)) => match name.as_str() {
            // `'studio'` is the Tau viewer's default environment, which is
            // still the room until the viewer flips to its softbox studio.
            "studio" | "room" => (true, EnvironmentSource::Room, studio.environment_intensity),
            "none" => (false, EnvironmentSource::Room, studio.environment_intensity),
            other => {
                return Err(RenderError::Parse(format!(
                    "lighting.environment {other:?} not studio/room/none"
                )));
            }
        },
        Some(EnvironmentRequest::Object(object)) => {
            let source = resolve_environment_object(object)?;
            let intensity = object.intensity.unwrap_or(studio.environment_intensity);
            if !intensity.is_finite() || !(0.0..=MAX_ENVIRONMENT_INTENSITY).contains(&intensity) {
                return Err(RenderError::Parse(format!(
                    "lighting.environment.intensity {intensity} outside 0..={MAX_ENVIRONMENT_INTENSITY}"
                )));
            }
            (true, source, intensity)
        }
    };
    let space = match rig.space.as_deref() {
        None | Some("view") => LightingSpace::View,
        Some("world") => LightingSpace::World,
        Some(other) => {
            return Err(RenderError::Parse(format!(
                "lighting.space {other:?} not view/world"
            )));
        }
    };

    Ok(ResolvedLighting {
        lights,
        positional,
        headlamp,
        ambient,
        environment,
        environment_source,
        environment_intensity,
        space,
        exposure,
    })
}

/// A zero intensity switches the headlamp off and frees its light slot.
fn resolve_headlamp(request: &HeadlampRequest) -> Result<Option<Headlamp>, RenderError> {
    let viewer = Headlamp::VIEWER;
    let intensity = request.intensity.unwrap_or(viewer.intensity);
    if !intensity.is_finite() || !(0.0..=MAX_LIGHT_COLOR).contains(&intensity) {
        return Err(RenderError::Parse(format!(
            "lighting.headlamp.intensity {intensity} outside 0..={MAX_LIGHT_COLOR}"
        )));
    }
    let mut offsets = [viewer.right_offset, viewer.up_offset];
    for ((offset, requested), name) in offsets
        .iter_mut()
        .zip([request.right_offset, request.up_offset])
        .zip(["rightOffset", "upOffset"])
    {
        *offset = requested.unwrap_or(*offset);
        if !offset.is_finite() || offset.abs() > MAX_RIG_EXTENT {
            return Err(RenderError::Parse(format!(
                "lighting.headlamp.{name} {offset} outside -{MAX_RIG_EXTENT}..={MAX_RIG_EXTENT}"
            )));
        }
    }
    Ok((intensity > 0.0).then_some(Headlamp {
        intensity,
        right_offset: offsets[0],
        up_offset: offsets[1],
    }))
}

/// An environment object names its content: a preset, or a surround and
/// cards. An object with neither used to mean the room by omission.
fn resolve_environment_object(
    object: &EnvironmentObjectRequest,
) -> Result<EnvironmentSource, RenderError> {
    match object.space.as_deref() {
        None | Some("view") => {}
        Some(other) => {
            return Err(RenderError::Parse(format!(
                "lighting.environment.space {other:?} not view"
            )));
        }
    }
    if let Some(preset) = object.preset.as_deref() {
        if object.surround.is_some() || object.cards.is_some() {
            return Err(RenderError::Parse(
                "lighting.environment.preset cannot be combined with surround or cards".into(),
            ));
        }
        return match preset {
            "studio" | "room" => Ok(EnvironmentSource::Room),
            other => Err(RenderError::Parse(format!(
                "lighting.environment.preset {other:?} not studio/room"
            ))),
        };
    }
    if object.surround.is_none() && object.cards.is_none() {
        return Err(RenderError::Parse(
            "lighting.environment must state its content: preset, surround or cards".into(),
        ));
    }
    let surround = match &object.surround {
        None => EnvironmentSurround::default(),
        Some(surround) => {
            for (value, name) in [
                (surround.zenith, "zenith"),
                (surround.horizon, "horizon"),
                (surround.nadir, "nadir"),
            ] {
                check_range(
                    value,
                    &format!("lighting.environment.surround.{name}"),
                    &RADIANCE_RANGE,
                )?;
            }
            EnvironmentSurround {
                zenith: surround.zenith,
                horizon: surround.horizon,
                nadir: surround.nadir,
            }
        }
    };
    let cards = match object.cards.as_deref() {
        None => Vec::new(),
        Some(cards) => resolve_environment_cards(cards)?,
    };
    Ok(EnvironmentSource::Analytic(AnalyticEnvironment {
        surround,
        cards,
    }))
}

fn check_range(
    value: f32,
    name: &str,
    range: &std::ops::RangeInclusive<f32>,
) -> Result<(), RenderError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(RenderError::Parse(format!(
            "{name} {value} outside {}..={}",
            range.start(),
            range.end()
        )))
    }
}

fn resolve_environment_cards(
    requested: &[EnvironmentCardRequest],
) -> Result<Vec<EnvironmentCard>, RenderError> {
    if requested.len() > MAX_ENVIRONMENT_CARDS {
        return Err(RenderError::Parse(format!(
            "lighting.environment.cards: at most {MAX_ENVIRONMENT_CARDS} cards, received {}",
            requested.len()
        )));
    }
    requested
        .iter()
        .enumerate()
        .map(|(index, card)| {
            // A JSON number beyond f32 parses to infinity, so finiteness is
            // checked where no range does it.
            let name = format!("lighting.environment.cards[{index}]");
            if card.direction.iter().any(|axis| !axis.is_finite()) {
                return Err(RenderError::Parse(format!(
                    "{name}.direction must be finite"
                )));
            }
            // As the Tau viewer's resolver: only a zero vector is rejected;
            // any other finite direction normalizes scale-safely.
            if card.direction.iter().all(|axis| *axis == 0.0) {
                return Err(RenderError::Parse(format!(
                    "{name}.direction must be non-zero"
                )));
            }
            for (side, axis) in card.size.iter().zip(["width", "height"]) {
                check_range(*side, &format!("{name}.size {axis}"), &CARD_SIZE_RANGE)?;
            }
            check_range(card.radiance, &format!("{name}.radiance"), &RADIANCE_RANGE)?;
            let roundness = card.roundness.unwrap_or(0.0);
            check_range(
                roundness,
                &format!("{name}.roundness"),
                &CARD_ROUNDNESS_RANGE,
            )?;
            let feather_degrees = card.feather_degrees.unwrap_or(0.0);
            check_range(
                feather_degrees,
                &format!("{name}.featherDegrees"),
                &CARD_FEATHER_RANGE,
            )?;
            let roll_degrees = card.roll_degrees.unwrap_or(0.0);
            if !roll_degrees.is_finite() {
                return Err(RenderError::Parse(format!(
                    "{name}.rollDegrees must be finite"
                )));
            }
            Ok(EnvironmentCard {
                direction: card.direction,
                size: card.size,
                radiance: card.radiance,
                roundness,
                feather_degrees,
                roll_degrees,
            })
        })
        .collect()
}

fn validate_optional_label(label: Option<&str>, name: &str) -> Result<(), RenderError> {
    let Some(label) = label else {
        return Ok(());
    };
    if label.trim().is_empty() {
        return Err(RenderError::Parse(format!(
            "{name} must be a non-empty string"
        )));
    }
    if label.chars().count() > 64 {
        return Err(RenderError::Parse(format!(
            "{name} must contain at most 64 characters"
        )));
    }
    if let Some(character) = label.chars().find(|character| {
        let code = u32::from(*character);
        !((0x20..=0x7e).contains(&code) || matches!(code, 0xb5 | 0x2014 | 0x2212))
    }) {
        return Err(RenderError::Parse(format!(
            "{name} contains unsupported character {character:?}"
        )));
    }
    Ok(())
}

fn valid_view_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_vec3_near(actual: glam::Vec3, expected: glam::Vec3) {
        assert!(
            actual.abs_diff_eq(expected, 1e-6),
            "expected {expected:?}, got {actual:?}"
        );
    }

    /// `(up, direction)` for a fit camera, `None` for a fixed one.
    fn fit_orientation(camera: RenderCamera) -> Option<([f32; 3], [f32; 3])> {
        match camera {
            RenderCamera::Fit { up, direction, .. } => Some((up, direction)),
            RenderCamera::Fixed { .. } => None,
        }
    }

    #[test]
    fn eight_k_extent_is_admitted_and_larger_extents_are_rejected() {
        let (single, _) =
            RenderRequest::from_json(r#"{"format":"png","width":8192,"height":8192}"#)
                .unwrap()
                .resolve()
                .unwrap();
        assert_eq!((single.width, single.height), (8192, 8192));
        let (_, _, views, _) = RenderImagesRequest::from_json(
            r#"{"format":"png","views":[{"id":"max","width":8192,"height":8192}]}"#,
        )
        .unwrap()
        .resolve()
        .unwrap();
        assert_eq!((views[0].width, views[0].height), (Some(8192), Some(8192)));
        assert!(
            RenderRequest::from_json(r#"{"format":"png","width":8193}"#)
                .unwrap()
                .resolve()
                .is_err()
        );
        assert!(
            RenderImagesRequest::from_json(
                r#"{"format":"png","views":[{"id":"over","height":8193}]}"#
            )
            .unwrap()
            .resolve()
            .is_err()
        );
    }

    #[test]
    fn singular_defaults_annotations_off() {
        let (options, format) = RenderRequest::from_json(r#"{"format":"png"}"#)
            .expect("parse")
            .resolve()
            .expect("resolve");
        assert_eq!((options.width, options.height), (768, 432));
        assert_eq!(options.camera, RenderCamera::default());
        assert!(!options.axes);
        assert!(options.label.is_none());
        assert!(!options.scale_bar);
        assert_eq!(format, ImageFormat::Png);
    }

    #[test]
    fn omitted_ao_is_enabled_and_zero_intensity_disables_it() {
        let (single, _) = RenderRequest::from_json(r#"{"format":"raw"}"#)
            .expect("single request")
            .resolve()
            .expect("single defaults");
        let (batch, _, _, _) =
            RenderImagesRequest::from_json(r#"{"format":"raw","views":[{"id":"front"}]}"#)
                .expect("batch request")
                .resolve()
                .expect("batch defaults");
        assert!(single.ao.is_some_and(|ao| ao.intensity > 0.0));
        assert_eq!(batch.ao, single.ao);
        assert_eq!(RenderOptions::default().ao, single.ao);
        let (disabled, _) = RenderRequest::from_json(r#"{"format":"raw","ao":{"intensity":0}}"#)
            .expect("disabled request")
            .resolve()
            .expect("disabled AO");
        assert_eq!(disabled.ao.expect("runtime controls").intensity, 0.0);
    }

    #[test]
    fn gradient_backgrounds_resolve_and_reject_bad_values() {
        let resolve =
            |json: &str| RenderRequest::from_json(json).and_then(|request| request.resolve());
        let (flat, _) = resolve(r#"{"format":"raw","background":[0,0.5,1,1]}"#).expect("flat");
        assert_eq!(flat.background, Some([0.0, 0.5, 1.0, 1.0]));
        assert_eq!(flat.background_gradient, None);
        let (gradient, _) = resolve(
            r#"{"format":"raw","background":{"kind":"linear","stops":[{"offset":0,"color":[1,1,1,1]},{"offset":1,"color":[0,0,0,0.5]}]}}"#,
        )
        .expect("gradient");
        assert_eq!(gradient.background, None);
        let resolved = gradient.background_gradient.expect("gradient resolved");
        assert_eq!(resolved.angle, 180.0);
        assert_eq!(
            resolved.stops,
            vec![([1.0; 4], 0.0), ([0.0, 0.0, 0.0, 0.5], 1.0)]
        );
        assert!(!resolved.is_opaque());
        let (batch, _, _, _) = RenderImagesRequest::from_json(
            r#"{"format":"raw","background":{"kind":"linear","angle":90,"stops":[{"offset":0,"color":[1,1,1,1]},{"offset":0,"color":[0,0,0,1]}]},"views":[{"id":"a"}]}"#,
        )
        .and_then(|request| request.resolve())
        .expect("batch gradient");
        let batch = batch.background_gradient.expect("batch gradient resolved");
        assert_eq!(batch.angle, 90.0);
        // A large angle is reduced before it narrows to f32, keeping its direction.
        let (turned, _) = resolve(
            r#"{"format":"raw","background":{"kind":"linear","angle":360000090,"stops":[{"offset":0,"color":[1,1,1,1]},{"offset":1,"color":[0,0,0,1]}]}}"#,
        )
        .expect("large angle");
        assert_eq!(turned.background_gradient.expect("turned").angle, 90.0);
        assert!(batch.is_opaque());
        let stop = |offset: &str, color: &str| format!(r#"{{"offset":{offset},"color":{color}}}"#);
        let white = "[1,1,1,1]";
        for (stops, kind, message) in [
            (vec![stop("0", white)], "linear", "between 2 and 8 stops"),
            (vec![stop("0", white); 9], "linear", "between 2 and 8 stops"),
            (
                vec![stop("0.5", white), stop("0.25", white)],
                "linear",
                "stops[1].offset must be from 0.5 to 1",
            ),
            (
                vec![stop("0", white), stop("1.5", white)],
                "linear",
                "stops[1].offset must be from 0 to 1",
            ),
            (
                vec![stop("0", "[2,0,0,1]"), stop("1", white)],
                "linear",
                "stops[0].color channels outside 0..=1",
            ),
            (
                vec![stop("0", white), stop("1", white)],
                "radial",
                "not linear",
            ),
        ] {
            let json = format!(
                r#"{{"format":"raw","background":{{"kind":"{kind}","stops":[{}]}}}}"#,
                stops.join(",")
            );
            let error = resolve(&json).expect_err(&json).to_string();
            assert!(error.contains(message), "{json}: {error}");
        }
        for json in [
            r#"{"format":"raw","background":{"kind":"linear","stops":[],"extra":1}}"#,
            r#"{"format":"raw","background":[1,1,1]}"#,
            r#"{"format":"raw","background":null}"#,
        ] {
            assert!(resolve(json).is_err(), "{json}");
        }
        let not_finite = BackgroundGradient {
            angle: f32::INFINITY,
            stops: resolved.stops,
        };
        assert!(
            validate_gradient(&not_finite)
                .expect_err("infinite angle")
                .to_string()
                .contains("background.angle must be finite")
        );
    }

    #[test]
    fn grounds_resolve_defaults_overrides_world_bases_and_reject_bad_values() {
        let resolve = |json: &str| {
            RenderRequest::from_json(&format!(r#"{{"format":"raw",{json}}}"#))
                .and_then(|request| request.resolve())
                .map(|(options, _)| options.ground)
        };
        assert_eq!(resolve(r#""lines":false"#).expect("absent"), None);
        assert_eq!(resolve(r#""ground":false"#).expect("off"), None);
        let dark = resolve(r#""ground":true"#).expect("on").expect("ground");
        assert_eq!(dark, GroundOptions::default());
        assert_eq!(resolve(r#""ground":{}"#).expect("empty"), Some(dark));
        let light = resolve(
            r#""ground":{"color":[0.1,0.1,0.2,1],"shadow":{"opacity":0.5,"gamma":1},"contact":{"opacity":0.55},"light":false,"occlusion":true,"pool":{"strength":0.12},"grounded":0.01,"floating":1,"horizonFade":6}"#,
        )
        .expect("light")
        .expect("ground");
        assert_eq!(
            light,
            GroundOptions {
                color: [0.1, 0.1, 0.2, 1.0],
                shadow: Some(GroundShadow {
                    opacity: 0.5,
                    gamma: 1.0
                }),
                contact: Some(GroundContact { opacity: 0.55 }),
                light: None,
                pool: Some(GroundPool {
                    strength: 0.12,
                    ..GroundPool::default()
                }),
                grounded: 0.01,
                floating: 1.0,
                horizon_fade: 6.0,
                ..dark
            }
        );
        let parts = resolve(
            r#""ground":{"shadow":true,"contact":false,"light":{"color":[1,1,1,1],"opacity":0.2,"falloff":2,"minFalloff":0.1,"extent":3},"occlusion":{"strength":0.5,"falloff":0.1,"upward":1},"pool":{"exposure":1,"extent":2}}"#,
        )
        .expect("parts")
        .expect("ground");
        assert_eq!(parts.contact, None);
        assert_eq!(
            parts.light,
            Some(GroundLight {
                color: [1.0; 4],
                opacity: 0.2,
                falloff: 2.0,
                min_falloff: 0.1,
                extent: 3.0
            })
        );
        assert_eq!(
            parts.occlusion,
            Some(GroundOcclusion {
                strength: 0.5,
                falloff: 0.1,
                upward: 1.0
            })
        );
        assert_eq!(
            parts.pool,
            Some(GroundPool {
                exposure: 1.0,
                strength: 0.35,
                extent: 2.0
            })
        );
        // The viewer's basis for the caller's up axis, in glTF axes.
        for (world, basis) in [
            (
                r#""world":{"up":"+z","forward":"-y"}"#,
                [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
            ),
            (
                r#""world":{"up":"+x","forward":"+z"}"#,
                [[0.0, 0.0, -1.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            ),
            (
                r#""world":{"up":"-z","forward":"+y"}"#,
                [[1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            ),
        ] {
            let resolved = resolve(&format!(r#"{world},"ground":true"#))
                .expect("world")
                .expect("ground")
                .basis;
            assert_eq!(
                resolved[2],
                [0.0, 1.0, 0.0],
                "{world}: up is the caller's up"
            );
            if basis[1] != [0.0; 3] {
                assert_eq!(resolved, basis, "{world}");
            }
            let [across, along, up] = resolved.map(glam::Vec3::from);
            assert!(
                across.cross(along).distance(up) < 1e-6,
                "{world}: right-handed"
            );
        }
        for (json, message) in [
            (r#""ground":null"#, "invalid type: null"),
            (r#""ground":{"scheme":"dark"}"#, "unknown field `scheme`"),
            (r#""ground":{"shadow":1}"#, "invalid type"),
            (r#""ground":{"grounded":2}"#, "ground.grounded outside"),
            (r#""ground":{"floating":-1}"#, "ground.floating outside"),
            (
                r#""ground":{"horizonFade":0}"#,
                "ground.horizonFade outside",
            ),
            (
                r#""ground":{"shadow":{"opacity":2}}"#,
                "ground.shadow.opacity outside",
            ),
            (
                r#""ground":{"shadow":{"gamma":0}}"#,
                "ground.shadow.gamma outside",
            ),
            (
                r#""ground":{"contact":{"opacity":2}}"#,
                "ground.contact.opacity outside",
            ),
            (
                r#""ground":{"light":{"opacity":2}}"#,
                "ground.light.opacity outside",
            ),
            (
                r#""ground":{"light":{"falloff":0}}"#,
                "ground.light.falloff outside",
            ),
            (
                r#""ground":{"light":{"minFalloff":11}}"#,
                "ground.light.minFalloff outside",
            ),
            (
                r#""ground":{"light":{"extent":11}}"#,
                "ground.light.extent outside",
            ),
            (
                r#""ground":{"occlusion":{"strength":2}}"#,
                "ground.occlusion.strength outside",
            ),
            (
                r#""ground":{"occlusion":{"falloff":0}}"#,
                "ground.occlusion.falloff outside",
            ),
            (
                r#""ground":{"occlusion":{"upward":2}}"#,
                "ground.occlusion.upward outside",
            ),
            (
                r#""ground":{"pool":{"exposure":101}}"#,
                "ground.pool.exposure outside",
            ),
            (
                r#""ground":{"pool":{"strength":5}}"#,
                "ground.pool.strength outside",
            ),
            (
                r#""ground":{"pool":{"extent":0}}"#,
                "ground.pool.extent outside",
            ),
            (
                r#""ground":{"color":[2,0,0,1]}"#,
                "ground.color channels outside",
            ),
            (
                r#""ground":{"light":{"color":[0,0,-1,1]}}"#,
                "ground.light.color channels outside",
            ),
        ] {
            let error = resolve(json).expect_err(json).to_string();
            assert!(error.contains(message), "{json}: {error}");
        }
        let skewed = GroundOptions {
            basis: [[1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            ..GroundOptions::default()
        };
        assert!(validate_ground(&skewed).is_err());
        let long = GroundOptions {
            basis: [[2.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
            ..GroundOptions::default()
        };
        assert!(validate_ground(&long).is_err());
    }

    #[test]
    fn emitters_and_bloom_resolve_defaults_overrides_and_reject_bad_values() {
        let resolve =
            |json: &str| RenderRequest::from_json(json).and_then(|request| request.resolve());
        let (plain, _) = resolve(r#"{"format":"raw"}"#).expect("defaults");
        assert_eq!(plain.emitter_threshold, 0.6);
        assert_eq!(plain.bloom, None);
        for off in [
            r#"{"format":"raw","bloom":false}"#,
            r#"{"format":"raw","emitters":{}}"#,
        ] {
            assert_eq!(resolve(off).expect("off").0.bloom, None);
        }
        let (on, _) = resolve(r#"{"format":"raw","bloom":true}"#).expect("viewer bloom");
        assert_eq!(
            on.bloom,
            Some(Bloom {
                strength: 0.8,
                radius: 0.4
            })
        );
        let (batch, _, _, _) = RenderImagesRequest::from_json(
            r#"{"format":"raw","emitters":{"threshold":2},"bloom":{"radius":1},"views":[{"id":"a"}]}"#,
        )
        .and_then(|request| request.resolve())
        .expect("batch overrides");
        assert_eq!(batch.emitter_threshold, 2.0);
        assert_eq!(
            batch.bloom,
            Some(Bloom {
                strength: 0.8,
                radius: 1.0
            })
        );
        for invalid in [
            r#"{"format":"raw","emitters":null}"#,
            r#"{"format":"raw","bloom":null}"#,
            r#"{"format":"raw","bloom":1}"#,
            r#"{"format":"raw","bloom":{"glow":1}}"#,
            r#"{"format":"raw","bloom":{"strength":null}}"#,
            r#"{"format":"raw","bloom":{"strength":4}}"#,
            r#"{"format":"raw","bloom":{"radius":-0.1}}"#,
            r#"{"format":"raw","emitters":{"threshold":-1}}"#,
            r#"{"format":"raw","emitters":{"threshold":70000}}"#,
            r#"{"format":"raw","emitters":{"lights":null}}"#,
            r#"{"format":"raw","emitters":{"lights":1}}"#,
            r#"{"format":"raw","emitters":{"lights":{"limit":2}}}"#,
            r#"{"format":"raw","emitters":{"lights":{"gain":-1}}}"#,
            r#"{"format":"raw","emitters":{"lights":{"gain":1001}}}"#,
            r#"{"format":"raw","emitters":{"lights":{"maxLights":5}}}"#,
            r#"{"format":"raw","emitters":{"lights":{"maxLights":1.5}}}"#,
            r#"{"format":"raw","emitters":{"lights":{"patchDirectionality":1.1}}}"#,
        ] {
            assert!(resolve(invalid).is_err(), "{invalid}");
        }
        assert!(validate_emission(f32::NAN, None, None).is_err());
        let five = EmitterLights {
            max_lights: 5,
            ..EmitterLights::default()
        };
        assert!(validate_emission(0.6, None, Some(&five)).is_err());
    }

    #[test]
    fn ao_defaults_and_admission_match_in_single_and_batch_requests() {
        let (single, _) = RenderRequest::from_json(r#"{"format":"raw","ao":{}}"#)
            .expect("AO request")
            .resolve()
            .expect("AO defaults");
        assert_eq!(
            single.ao,
            Some(AmbientOcclusion {
                radius_pixels: None,
                intensity: 0.75,
                distance_falloff: 0.5,
                falloff_end_ratio: 22.0,
                falloff_range: 0.8,
                denoise_depth_tolerance: 0.1,
                samples: 16,
                resolution_scale: 0.5,
            })
        );
        let (batch, _, _, _) = RenderImagesRequest::from_json(
            r#"{"format":"raw","ao":{"radiusPixels":12,"intensity":2,"distanceFalloff":0.25},"views":[{"id":"front"}]}"#,
        )
        .expect("batch AO request")
        .resolve()
        .expect("batch AO controls");
        assert_eq!(
            batch.ao,
            Some(AmbientOcclusion {
                radius_pixels: Some(12.0),
                intensity: 2.0,
                distance_falloff: 0.25,
                ..AmbientOcclusion::default()
            })
        );
        for invalid in [
            r#"{"format":"raw","ao":null}"#,
            r#"{"format":"raw","ao":{"intensity":null}}"#,
            r#"{"format":"raw","ao":{"radiusPixels":0}}"#,
            r#"{"format":"raw","ao":{"distanceFalloff":2}}"#,
            r#"{"format":"raw","ao":{"other":1}}"#,
        ] {
            assert!(
                RenderRequest::from_json(invalid)
                    .and_then(|request| request.resolve())
                    .is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn gtao_controls_resolve_and_each_rejection_names_its_field() {
        let (single, _) = RenderRequest::from_json(
            r#"{"format":"raw","ao":{"falloffEndRatio":4,"falloffRange":0.5,"denoiseDepthTolerance":0.5,"samples":30,"resolutionScale":1}}"#,
        )
        .expect("GTAO request")
        .resolve()
        .expect("GTAO controls");
        assert_eq!(
            single.ao,
            Some(AmbientOcclusion {
                falloff_end_ratio: 4.0,
                falloff_range: 0.5,
                denoise_depth_tolerance: 0.5,
                samples: 30,
                resolution_scale: 1.0,
                ..AmbientOcclusion::default()
            })
        );
        let (batch, _, _, _) = RenderImagesRequest::from_json(
            r#"{"format":"raw","ao":{"samples":8},"views":[{"id":"front"}]}"#,
        )
        .expect("batch GTAO request")
        .resolve()
        .expect("batch GTAO controls");
        assert_eq!(batch.ao.expect("AO").samples, 8);
        for (field, expected) in [
            (
                r#""falloffEndRatio":0"#,
                "parse: ao.falloffEndRatio outside 0.1..=100.0",
            ),
            (
                r#""falloffEndRatio":101"#,
                "parse: ao.falloffEndRatio outside 0.1..=100.0",
            ),
            (
                r#""falloffRange":0"#,
                "parse: ao.falloffRange outside 0.01..=1.0",
            ),
            (
                r#""denoiseDepthTolerance":0"#,
                "parse: ao.denoiseDepthTolerance outside 0.01..=10.0",
            ),
            (r#""samples":0"#, "parse: ao.samples outside 1..=64"),
            (r#""samples":65"#, "parse: ao.samples outside 1..=64"),
            (r#""samples":16.5"#, "parse: ao.samples must be an integer"),
            (
                r#""resolutionScale":0.2"#,
                "parse: ao.resolutionScale outside 0.25..=1.0",
            ),
            (
                r#""resolutionScale":1.5"#,
                "parse: ao.resolutionScale outside 0.25..=1.0",
            ),
        ] {
            let error =
                RenderRequest::from_json(&format!(r#"{{"format":"raw","ao":{{{field}}}}}"#))
                    .and_then(|request| request.resolve())
                    .expect_err(field);
            assert_eq!(error.to_string(), expected);
        }
        for invalid in [
            AmbientOcclusion {
                falloff_end_ratio: f32::NAN,
                ..AmbientOcclusion::default()
            },
            AmbientOcclusion {
                samples: 0,
                ..AmbientOcclusion::default()
            },
            AmbientOcclusion {
                resolution_scale: 0.0,
                ..AmbientOcclusion::default()
            },
        ] {
            assert!(validate_ao(&invalid).is_err());
        }
        assert!(validate_ao(&AmbientOcclusion::default()).is_ok());
    }

    #[test]
    fn tone_mapping_resolves_every_operator_and_names_unknown_ones() {
        let (default, _) = RenderRequest::from_json(r#"{"format":"raw"}"#)
            .expect("request")
            .resolve()
            .expect("default tone mapping");
        assert_eq!(default.tone_mapping, ToneMapping::Neutral);
        for (name, expected) in [
            ("neutral", ToneMapping::Neutral),
            ("aces", ToneMapping::Aces),
            ("linear", ToneMapping::Linear),
            ("none", ToneMapping::None),
        ] {
            let (single, _) =
                RenderRequest::from_json(&format!(r#"{{"format":"raw","toneMapping":"{name}"}}"#))
                    .expect("request")
                    .resolve()
                    .expect("tone mapping");
            assert_eq!(single.tone_mapping, expected);
            let (batch, _, _, _) = RenderImagesRequest::from_json(&format!(
                r#"{{"format":"raw","toneMapping":"{name}","views":[{{"id":"front"}}]}}"#
            ))
            .expect("batch request")
            .resolve()
            .expect("batch tone mapping");
            assert_eq!(batch.tone_mapping, expected);
        }
        let error = RenderRequest::from_json(r#"{"format":"raw","toneMapping":"agx"}"#)
            .and_then(|request| request.resolve())
            .expect_err("unknown operator");
        assert_eq!(
            error.to_string(),
            r#"parse: toneMapping "agx" not neutral/aces/linear/none"#
        );
    }

    #[test]
    fn gtao_samples_split_like_gtao_node() {
        assert_eq!(crate::gtao_slices_and_steps(16), (3.0, 6.0));
        assert_eq!(crate::gtao_slices_and_steps(8), (3.0, 10.0 / 3.0));
        assert_eq!(crate::gtao_slices_and_steps(29), (3.0, 31.0 / 3.0));
        assert_eq!(crate::gtao_slices_and_steps(30), (5.0, 34.0 / 5.0));
        assert_eq!(crate::gtao_slices_and_steps(64), (5.0, 68.0 / 5.0));
        assert_eq!(crate::ao_extent(769, 577, 0.5), (385, 289));
        assert_eq!(crate::ao_extent(768, 576, 0.5), (384, 288));
        assert_eq!(crate::ao_extent(768, 576, 1.0), (768, 576));
        assert_eq!(crate::ao_extent(17, 16, 0.25), (4, 4));
    }

    #[test]
    fn world_basis_is_proper_and_tau_world_matches_the_canonical_mapping() {
        let default = resolve_world(None).expect("default world");
        assert_eq!(default.rotation, glam::Mat3::IDENTITY);
        assert_eq!(default.axes, RenderOptions::default().world_axes);

        let tau = resolve_world(Some(&WorldRequest {
            up: Some(Some("+z".into())),
            forward: Some(Some("-y".into())),
            unit: Some("millimeter".into()),
        }))
        .expect("Tau world");
        assert!((tau.rotation.determinant() - 1.0).abs() < 1e-6);
        assert!(
            (tau.rotation.transpose() * tau.rotation - glam::Mat3::IDENTITY)
                .to_cols_array()
                .iter()
                .all(|value| value.abs() < 1e-6)
        );
        assert_eq!(
            tau.axes,
            [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]]
        );
        assert_vec3_near(
            tau.point(glam::Vec3::new(1000.0, 2000.0, 3000.0)),
            glam::Vec3::new(1.0, 3.0, -2.0),
        );
        assert_eq!(
            signed_axis("-z", "axis").expect("negative Z").1,
            glam::Vec3::NEG_Z
        );
        assert!(signed_axis("sideways", "axis").is_err());

        let axes = ["+x", "-x", "+y", "-y", "+z", "-z"];
        let mut accepted = 0;
        for up in axes {
            for forward in axes {
                if up[1..] == forward[1..] {
                    let collinear = resolve_world(Some(&WorldRequest {
                        up: Some(Some(up.into())),
                        forward: Some(Some(forward.into())),
                        unit: None,
                    }))
                    .expect_err("collinear signed-axis pair");
                    assert_eq!(
                        collinear.to_string(),
                        "parse: world.up and world.forward must name different axes"
                    );
                    continue;
                }
                let world = resolve_world(Some(&WorldRequest {
                    up: Some(Some(up.into())),
                    forward: Some(Some(forward.into())),
                    unit: None,
                }))
                .expect("every non-collinear signed-axis pair");
                assert!((world.rotation.determinant() - 1.0).abs() < 1e-6);
                accepted += 1;
            }
        }
        assert_eq!(accepted, 24);

        for request in [
            WorldRequest {
                up: Some(Some("+z".into())),
                forward: None,
                unit: None,
            },
            WorldRequest {
                up: None,
                forward: Some(Some("-y".into())),
                unit: None,
            },
            WorldRequest {
                up: None,
                forward: None,
                unit: Some("inch".into()),
            },
        ] {
            assert!(resolve_world(Some(&request)).is_err());
        }

        // An explicit JSON `null` is a caller mistake, not an omission: serde
        // collapses both to `None` unless the field is `Option<Option<_>>`, and
        // the TypeScript facade rejects `null` outright. Omitting both fields
        // still takes the documented `+y`/`+z` defaults.
        for (world, message) in [
            (r#"{"up":null}"#, "parse: world.up must not be null"),
            (
                r#"{"forward":null}"#,
                "parse: world.forward must not be null",
            ),
            (
                r#"{"up":null,"forward":null}"#,
                "parse: world.up must not be null",
            ),
            (
                r#"{"up":null,"forward":"+z"}"#,
                "parse: world.up must not be null",
            ),
        ] {
            let error = RenderRequest::from_json(&format!(r#"{{"format":"png","world":{world}}}"#))
                .expect("parse")
                .resolve()
                .expect_err("explicit null world axis");
            assert_eq!(error.to_string(), message, "for world {world}");
        }
        let omitted = RenderRequest::from_json(r#"{"format":"png","world":{"unit":"millimeter"}}"#)
            .expect("parse")
            .resolve()
            .expect("omitted axes keep the defaults");
        assert_eq!(omitted.0.world_axes, RenderOptions::default().world_axes);
    }

    #[test]
    fn default_fit_camera_uses_the_declared_world_up() {
        // D4: the default direction is the same 45/30 orbit in every declared
        // basis, so it resolves to one vector — and that vector is the historic
        // Y-up literal, bit for bit, so default glTF renders cannot move.
        const HISTORIC_LITERAL: [f32; 3] = [0.612_372_46, 0.5, 0.612_372_46];
        for (up, forward) in [
            ("+y", "+z"),
            ("+z", "-y"),
            ("+x", "+z"),
            ("-y", "+x"),
            ("-z", "-x"),
        ] {
            let options = RenderRequest::from_json(&format!(
                r#"{{"format":"png","world":{{"up":"{up}","forward":"{forward}"}}}}"#
            ))
            .expect("parse")
            .resolve_options()
            .expect("resolve");
            let (resolved_up, direction) =
                fit_orientation(options.camera).expect("default camera must fit");
            assert_vec3_near(resolved_up.into(), glam::Vec3::Y);
            assert_eq!(direction, HISTORIC_LITERAL, "world {up}/{forward}");
        }
        let fixed = RenderRequest::from_json(
            r#"{"format":"png","camera":{"framing":"fixed","position":[4,3,2],"target":[0,0,0],"up":[0,0,1]}}"#,
        )
        .expect("parse")
        .resolve_options()
        .expect("resolve");
        assert!(fit_orientation(fixed.camera).is_none());
        // Resolved space puts the declared up on Y, so the elevation reads back
        // as the 30 degrees the orbit asks for — not the ~37.8 the literal
        // substitution used to hand a Z-up caller.
        let elevation = glam::Vec3::from(HISTORIC_LITERAL)
            .dot(glam::Vec3::Y)
            .asin()
            .to_degrees();
        assert!((elevation - DEFAULT_FIT_ELEVATION_DEG as f32).abs() < 1.0e-4);
    }

    /// Resolve one request and hand back its camera's screen-up and direction.
    /// Resolution maps the declared world onto the engine basis, so a
    /// substituted `world.forward` reads back as `+Z` and `world.up` as `+Y`
    /// whichever axes the caller declared.
    fn resolved_orientation(json: &str) -> ([f32; 3], [f32; 3]) {
        let camera = RenderRequest::from_json(json)
            .expect("parse")
            .resolve_options()
            .expect("resolve")
            .camera;
        match camera {
            RenderCamera::Fit { up, direction, .. } => (up, direction),
            RenderCamera::Fixed {
                up,
                position,
                target,
                ..
            } => (
                up,
                (glam::Vec3::from(position) - glam::Vec3::from(target))
                    .normalize()
                    .to_array(),
            ),
        }
    }

    #[test]
    fn a_degenerate_up_resolves_to_a_declared_world_axis() {
        const FORWARD: [f32; 3] = [0.0, 0.0, 1.0];
        const UP: [f32; 3] = [0.0, 1.0, 0.0];

        // Fit at elevation ±90 puts the view on the pole an omitted `up`
        // already occupies; `world.forward` takes the roll.
        for direction in ["[0,1,0]", "[0,-1,0]"] {
            let (up, _) = resolved_orientation(&format!(
                r#"{{"format":"png","camera":{{"framing":"fit","direction":{direction}}}}}"#
            ));
            assert_eq!(up, FORWARD, "fit along {direction}");
        }
        // The same view in a declared world reads the same substitution there:
        // `world.forward` is `-y`, which resolution puts on `+Z`.
        assert_eq!(
            resolved_orientation(
                r#"{"format":"png","world":{"up":"+z","forward":"-y"},"camera":{"framing":"fit","direction":[0,0,1]}}"#
            ),
            (FORWARD, UP),
        );
        // An explicit `up` that contradicts an explicit `direction` resolves
        // the same way, for both framings.
        assert_eq!(
            resolved_orientation(
                r#"{"format":"png","camera":{"framing":"fit","direction":[0,2,0],"up":[0,3,0]}}"#
            ),
            (FORWARD, UP),
        );
        assert_eq!(
            resolved_orientation(
                r#"{"format":"png","camera":{"framing":"fixed","position":[0,4,0],"target":[0,0,0],"up":[0,1,0]}}"#
            ),
            (FORWARD, UP),
        );
        // A view along `world.forward` is the one case `world.forward` cannot
        // serve, so the second fallback — `world.up` — is taken.
        assert_eq!(
            resolved_orientation(
                r#"{"format":"png","camera":{"framing":"fit","direction":[0,0,1],"up":[0,0,5]}}"#
            ),
            (UP, FORWARD),
        );
        assert_eq!(
            resolved_orientation(
                r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,4],"target":[0,0,0],"up":[0,0,1]}}"#
            ),
            (UP, FORWARD),
        );
        assert_eq!(
            resolved_orientation(
                r#"{"format":"png","world":{"up":"+z","forward":"-y"},"camera":{"framing":"fit","direction":[0,-1,0],"up":[0,-1,0]}}"#
            ),
            (UP, FORWARD),
        );
        // An `up` that names a roll keeps it, so no accepted request moves.
        let request =
            r#"{"format":"png","camera":{"framing":"fit","direction":[0,1,0],"up":[1,0,0]}}"#;
        assert_eq!(resolved_orientation(request), ([1.0, 0.0, 0.0], UP));
        // Resolution reads the request and the declared world alone, so the
        // same request always names the same basis.
        assert_eq!(resolved_orientation(request), resolved_orientation(request));
    }

    #[test]
    fn caller_world_converts_every_spatial_request_value_once() {
        let options = RenderRequest::from_json(
            r#"{
                "format":"png",
                "world":{"up":"+z","forward":"-y","unit":"millimeter"},
                "camera":{"framing":"fixed","position":[1000,2000,3000],"target":[0,0,0],"up":[0,0,1],"projection":{"kind":"orthographic","verticalSpan":5000},"clipping":{"near":100,"far":100000}},
                "sections":{"planes":[{"point":[1000,2000,3000],"normal":[0,0,1]}]},
                "lighting":{"lights":[{"direction":[0,1,0],"color":[1,1,1]}],"space":"world"}
            }"#,
        )
        .expect("parse")
        .resolve_options()
        .expect("resolve");
        assert_eq!(
            options.camera,
            RenderCamera::Fixed {
                position: [1.0, 3.000_000_2, -2.0],
                target: [0.0; 3],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Orthographic {
                    vertical_span: Some(5.0),
                    zoom: 1.0,
                },
                clipping: Some(crate::ClipPlanes {
                    near: 0.1,
                    far: 100.000_01,
                }),
            }
        );
        let section = &options.sections.expect("sections").planes[0];
        assert_vec3_near(section.point.into(), glam::Vec3::new(1.0, 3.0, -2.0));
        assert_eq!(section.normal, [0.0, 1.0, 0.0]);
        assert_eq!(options.lighting.lights[0].direction, [0.0, 0.0, -1.0]);
    }

    #[test]
    fn a_label_alone_switches_the_label_annotation_on() {
        let (options, _) = RenderRequest::from_json(r#"{"format":"png","label":"gear"}"#)
            .expect("parse")
            .resolve()
            .expect("resolve");
        assert_eq!(options.label.as_deref(), Some("gear"));
        assert_eq!(
            RenderRequest::from_json(r#"{"format":"png","label":"gear","width":191}"#)
                .expect("parse")
                .resolve()
                .unwrap_err()
                .to_string(),
            "parse: annotated images must be at least 192x192"
        );
        assert_eq!(
            RenderImagesRequest::from_json(
                r#"{"format":"png","views":[{"id":"front","label":"Front","width":191}]}"#
            )
            .expect("parse")
            .resolve()
            .unwrap_err()
            .to_string(),
            "parse: views[0]: annotated images must be at least 192x192"
        );
    }

    #[test]
    fn a_batch_judges_annotated_dimensions_per_view() {
        // The shared pair is only a default: a view that overrides both is the
        // size that gets rendered and annotated.
        let (options, _, views, _) = RenderImagesRequest::from_json(
            r#"{"format":"png","axes":true,"width":128,"height":128,"views":[{"id":"front","width":512,"height":512}]}"#
        )
        .expect("parse")
        .resolve()
        .expect("resolve");
        assert_eq!((options.width, options.height), (128, 128));
        assert_eq!(views[0].width, Some(512));
        // A view that inherits the small shared pair still fails on its own size.
        assert_eq!(
            RenderImagesRequest::from_json(
                r#"{"format":"png","axes":true,"width":128,"height":128,"views":[{"id":"front"}]}"#
            )
            .expect("parse")
            .resolve()
            .unwrap_err()
            .to_string(),
            "parse: views[0]: annotated images must be at least 192x192"
        );
    }

    #[test]
    fn a_batch_resolves_each_view_primitive_selection() {
        let (_, _, views, _) = RenderImagesRequest::from_json(
            r#"{"format":"png","views":[{"id":"part","visiblePrimitives":[{"nodeIndex":2,"meshIndex":1,"primitiveIndex":0}]},{"id":"empty","visiblePrimitives":[]},{"id":"shared"}]}"#,
        )
        .expect("parse")
        .resolve()
        .expect("resolve");
        assert_eq!(
            views[0].visible_primitives,
            Some(vec![PrimitiveRef {
                node_index: 2,
                mesh_index: 1,
                primitive_index: 0,
            }])
        );
        assert_eq!(views[1].visible_primitives, Some(vec![]));
        assert_eq!(views[2].visible_primitives, None);
    }

    #[test]
    fn an_image_request_without_a_format_is_rejected() {
        // The TS façade makes `format` required, so no default can be right
        // here: an absent format is a caller mistake, not a request for PNG.
        for json in ["{}", r#"{"width":256}"#, r#"{"quality":0.9}"#] {
            let error = RenderRequest::from_json(json)
                .expect("parse")
                .resolve()
                .unwrap_err();
            assert_eq!(error.to_string(), "parse: format is required", "{json}");
        }
        assert_eq!(
            RenderImagesRequest::from_json(r#"{"views":[{"id":"front"}]}"#)
                .expect("parse")
                .resolve()
                .unwrap_err()
                .to_string(),
            "parse: format is required"
        );
        // The format-free resolution still answers, because it chooses no
        // encoder: it is what `resolve` layers the required format onto.
        let options = RenderRequest::from_json(r#"{"width":256}"#)
            .expect("parse")
            .resolve_options()
            .expect("resolve");
        assert_eq!(options.width, 256);
    }

    #[test]
    fn raw_resolves_as_a_format_and_ignores_quality() {
        for json in [r#"{"format":"raw"}"#, r#"{"format":"raw","quality":0.5}"#] {
            let (options, format) = RenderRequest::from_json(json)
                .expect("parse")
                .resolve()
                .expect("resolve");
            assert_eq!(format, ImageFormat::Raw, "{json}");
            assert_eq!((options.width, options.height), (768, 432));
        }
        // A per-view override picks it up through the same resolution, so one
        // plan can mix an encoded view with an unencoded one.
        let (_, shared, views, _) = RenderImagesRequest::from_json(
            r#"{"format":"webp","views":[{"id":"thumb"},{"id":"frame","format":"raw"}]}"#,
        )
        .expect("parse")
        .resolve()
        .expect("resolve");
        assert_eq!(shared, ImageFormat::WebP { quality: 100 });
        assert_eq!(views[0].format, None);
        assert_eq!(views[1].format, Some(ImageFormat::Raw));
    }

    #[test]
    fn webp_quality_below_one_is_always_lossy() {
        for (json, expected) in [
            (r#"{"format":"webp"}"#, 100u8),
            (r#"{"format":"webp","quality":1}"#, 100),
            (r#"{"format":"webp","quality":0.995}"#, 99),
            (r#"{"format":"webp","quality":0.9}"#, 90),
        ] {
            let (_, format) = RenderRequest::from_json(json)
                .expect("parse")
                .resolve()
                .expect("resolve");
            assert_eq!(format, ImageFormat::WebP { quality: expected }, "{json}");
        }
    }

    #[test]
    fn plural_resolves_shared_settings_and_ordered_views() {
        let (options, format, views, timings) = RenderImagesRequest::from_json(
            r#"{"format":"webp","axes":true,"scaleBar":true,"views":[{"id":"front","label":"Front"},{"id":"top","label":"Top"}]}"#,
        )
        .expect("parse")
        .resolve()
        .expect("resolve");
        assert!(options.axes);
        assert!(options.scale_bar);
        assert!(!timings);
        assert_eq!(views[0].label.as_deref(), Some("Front"));
        assert_eq!(format, ImageFormat::WebP { quality: 100 });
        assert_eq!(views[0].id, "front");
        assert_eq!(views[1].id, "top");
        assert_eq!(views[0].width, None);
        assert_eq!(views[0].format, None);
    }

    #[test]
    fn plural_resolves_per_view_output_overrides() {
        let (options, format, views, timings) = RenderImagesRequest::from_json(
            r#"{"format":"webp","quality":0.9,"width":768,"height":432,"timings":true,"views":[
                {"id":"card"},
                {"id":"og","width":1536,"height":804},
                {"id":"hero","format":"png"},
                {"id":"print","format":"jpeg","quality":0.8},
                {"id":"exact","quality":1}
            ]}"#,
        )
        .expect("parse")
        .resolve()
        .expect("resolve");
        assert!(timings);
        // Shared pair: lossy webp at 0.9.
        assert_eq!(format, ImageFormat::WebP { quality: 90 });
        // No overrides: shared values apply.
        assert_eq!(views[0].format, None);
        // Dimensions only: format untouched.
        assert_eq!((views[1].width, views[1].height), (Some(1536), Some(804)));
        assert_eq!(views[1].format, None);
        // Format override without quality: PNG ignores the shared quality.
        assert_eq!(views[2].format, Some(ImageFormat::Png));
        // Format + quality override.
        assert_eq!(views[3].format, Some(ImageFormat::Jpeg { quality: 80 }));
        // Quality override alone resolves against the shared format name, and
        // exactly 1 selects lossless per the shared WebP rule.
        assert_eq!(views[4].format, Some(ImageFormat::WebP { quality: 100 }));
        assert_eq!(options.width, 768);
    }

    #[test]
    fn rejects_invalid_singular_requests() {
        for json in [
            r#"{"format":"png","width":15}"#,
            r#"{"format":"png","margin":0.6}"#,
            r#"{"format":"png","quality":1.5}"#,
            r#"{"format":"png","up":"w"}"#,
            r#"{"format":"png","projection":"fish-eye"}"#,
            r#"{"format":"gif"}"#,
            r#"{"format":"png","background":[2.0,0.0,0.0,1.0]}"#,
            r#"{"format":"png","zoomLevel":1.8}"#,
            r#"{"format":"png","axes":true,"width":191}"#,
            r#"{"format":"png","label":"snowman ☃"}"#,
            "not json",
        ] {
            assert!(
                RenderRequest::from_json(json)
                    .and_then(|request| request.resolve())
                    .is_err()
            );
        }
    }

    #[test]
    fn rejects_invalid_plural_views_before_rendering() {
        for json in [
            r#"{"format":"png","views":[]}"#,
            r#"{"format":"png","views":[{"id":"../front"}]}"#,
            r#"{"format":"png","views":[{"id":"front"},{"id":"front"}]}"#,
            r#"{"format":"png","views":[{"id":"front","zoom":2}]}"#,
            r#"{"format":"png","views":[{"id":"front","camera":{"framing":"fit","direction":[0,0,0]}}]}"#,
            r#"{"format":"png","phi":90,"views":[{"id":"front"}]}"#,
            r#"{"format":"png","label":"shared","views":[{"id":"front"}]}"#,
        ] {
            assert!(
                RenderImagesRequest::from_json(json)
                    .and_then(|request| request.resolve())
                    .is_err()
            );
        }
    }

    #[test]
    fn removed_camera_fields_name_their_replacement() {
        assert!(RenderRequest::from_json("[]").is_err());
        assert!(RenderImagesRequest::from_json("not json").is_err());
        assert!(RenderImagesRequest::from_json(r#"{"views":[null]}"#).is_err());
        assert_eq!(
            RenderRequest::from_json(r#"{"format":"png","phi":60}"#)
                .unwrap_err()
                .to_string(),
            "parse: options.phi was removed; use options.camera with framing, Cartesian vectors, and a nested projection"
        );
        assert_eq!(
            RenderImagesRequest::from_json(
                r#"{"format":"png","views":[{"id":"front","theta":0}]}"#,
            )
            .unwrap_err()
            .to_string(),
            "parse: views[0].theta was removed; use views[0].camera with framing, Cartesian vectors, and a nested projection"
        );
    }

    #[test]
    fn rejects_invalid_per_view_output_overrides_by_name() {
        let cases = [
            (
                r#"{"format":"png","views":[{"id":"front","width":15}]}"#,
                "parse: views[0].width 15 outside 16..=8192",
            ),
            (
                r#"{"format":"png","views":[{"id":"front","height":8193}]}"#,
                "parse: views[0].height 8193 outside 16..=8192",
            ),
            (
                r#"{"format":"png","views":[{"id":"front","quality":1.5}]}"#,
                "parse: views[0].quality 1.5 outside 0..=1",
            ),
            (
                r#"{"format":"png","views":[{"id":"front","format":"gif"}]}"#,
                "parse: views[0]: format \"gif\" not png/webp/jpeg/jpg/raw",
            ),
            (
                r#"{"format":"png","axes":true,"views":[{"id":"front","width":191}]}"#,
                "parse: views[0]: annotated images must be at least 192x192",
            ),
        ];
        for (json, expected) in cases {
            let error = RenderImagesRequest::from_json(json)
                .and_then(|request| request.resolve())
                .unwrap_err()
                .to_string();
            assert_eq!(error, expected, "{json}");
        }
    }

    #[test]
    fn create_renderer_request_resolves_power_preferences() {
        assert_eq!(
            CreateRendererRequest::from_json(None)
                .expect("parse")
                .resolve()
                .expect("resolve"),
            wgpu::PowerPreference::HighPerformance
        );
        for (json, expected) in [
            (
                r#"{"powerPreference":"high-performance"}"#,
                wgpu::PowerPreference::HighPerformance,
            ),
            (
                r#"{"powerPreference":"low-power"}"#,
                wgpu::PowerPreference::LowPower,
            ),
            (r"{}", wgpu::PowerPreference::HighPerformance),
        ] {
            assert_eq!(
                CreateRendererRequest::from_json(Some(json))
                    .expect("parse")
                    .resolve()
                    .expect("resolve"),
                expected
            );
        }
        assert_eq!(
            CreateRendererRequest::from_json(Some(r#"{"powerPreference":"turbo"}"#))
                .expect("parse")
                .resolve()
                .unwrap_err()
                .to_string(),
            "parse: powerPreference \"turbo\" not high-performance/low-power"
        );
        assert!(CreateRendererRequest::from_json(Some(r#"{"battery":true}"#)).is_err());
        assert!(CreateRendererRequest::from_json(Some("not json")).is_err());
    }

    #[test]
    fn resolves_every_common_option_variant() {
        let json = r#"{"format":"jpeg","quality":0.8,"width":192,"height":193,"lineWidth":0.25,"surfaces":false,"lines":true,"visiblePrimitives":[{"nodeIndex":2,"meshIndex":1,"primitiveIndex":0}],"sections":{"planes":[{"point":[1,2,3],"normal":[2,0,0]}],"clipLines":false},"camera":{"framing":"fixed","position":[4,3,2],"target":[0,0,0],"up":[0,0,1],"projection":{"kind":"orthographic","verticalSpan":12,"zoom":1.5},"clipping":{"near":0.1,"far":100}},"background":[0,0.25,0.5,1],"label":"µ—−","axes":true,"scaleBar":true}"#;
        let (options, format) = RenderRequest::from_json(json)
            .expect("parse")
            .resolve()
            .expect("resolve");
        assert_eq!(options.width, 192);
        assert_eq!(options.height, 193);
        assert_eq!(options.line_width, 0.25);
        assert!(!options.surfaces);
        assert!(options.lines);
        assert_eq!(
            options.visible_primitives,
            Some(vec![PrimitiveRef {
                node_index: 2,
                mesh_index: 1,
                primitive_index: 0,
            }])
        );
        let sections = options.sections.as_ref().expect("sections");
        assert_eq!(sections.planes[0].normal, [1.0, 0.0, 0.0]);
        assert!(sections.clip_surfaces);
        assert!(!sections.clip_lines);
        assert!(options.axes);
        assert!(options.scale_bar);
        assert_eq!(
            options.camera.projection_kind(),
            crate::Projection::Orthographic
        );
        assert_eq!(format, ImageFormat::Jpeg { quality: 80 });
    }

    #[test]
    fn rejects_invalid_presentation_requests() {
        for json in [
            r#"{"format":"png","visiblePrimitives":[{"nodeIndex":0,"meshIndex":0,"primitiveIndex":0},{"nodeIndex":0,"meshIndex":0,"primitiveIndex":0}]}"#,
            r#"{"format":"png","sections":{"planes":[]}}"#,
            r#"{"format":"png","sections":{"planes":[{"point":[0,0,0],"normal":[0,0,0]}]}}"#,
        ] {
            assert!(
                RenderRequest::from_json(json)
                    .and_then(|request| request.resolve())
                    .is_err()
            );
        }
        // The limit itself resolves; one plane past it does not.
        let request = |count: usize| {
            let planes = (1..=count)
                .map(|index| format!(r#"{{"point":[0,0,0],"normal":[{index},1,0]}}"#))
                .collect::<Vec<_>>()
                .join(",");
            RenderRequest::from_json(&format!(
                r#"{{"format":"png","sections":{{"planes":[{planes}]}}}}"#
            ))
            .and_then(|request| request.resolve())
        };
        assert!(request(MAX_SECTION_PLANES).is_ok());
        assert_eq!(
            request(MAX_SECTION_PLANES + 1)
                .err()
                .map(|error| error.to_string()),
            Some(format!(
                "parse: sections.planes must contain between 1 and {MAX_SECTION_PLANES} planes"
            ))
        );
    }

    #[test]
    fn resolves_every_camera_arm_and_rejects_invalid_combinations() {
        let cases = [
            r#"{"format":"png","camera":{"framing":"fit"}}"#,
            r#"{"format":"png","camera":{"framing":"fit","direction":[1,-1,1],"up":[0,0,1],"margin":0.2,"projection":{"kind":"perspective","verticalFieldOfView":60}}}"#,
            // A degenerate `up` names a substitution, not a mistake.
            r#"{"format":"png","camera":{"framing":"fit","direction":[0,1,0],"up":[0,2,0]}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,1],"target":[0,0,0],"up":[0,0,1]}}"#,
            r#"{"format":"png","camera":{"framing":"fit","projection":{"kind":"orthographic"}}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[4,3,2],"target":[0,0,0],"up":[0,0,1]}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[4,3,2],"target":[0,0,0],"up":[0,0,1],"projection":{"kind":"perspective","verticalFieldOfView":35,"zoom":2},"clipping":{"near":0.1,"far":100}}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,10],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"orthographic","verticalSpan":20,"zoom":0.5}}}"#,
        ];
        for json in cases {
            RenderRequest::from_json(json)
                .expect("parse")
                .resolve()
                .expect("resolve");
        }

        for json in [
            r#"{"format":"png","camera":{"framing":"fit","direction":[0,0,0]}}"#,
            r#"{"format":"png","camera":{"framing":"fit","up":[0,0,0]}}"#,
            r#"{"format":"png","camera":{"framing":"fit","margin":0.6}}"#,
            r#"{"format":"png","camera":{"framing":"fit","projection":{"kind":"perspective","verticalFieldOfView":0}}}"#,
            r#"{"format":"png","camera":{"framing":"fit","projection":{"kind":"perspective","zoom":2}}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,0],"target":[0,0,0],"up":[0,1,0]}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,1],"target":[0,0,0],"up":[0,0,0]}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,1],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"orthographic","verticalSpan":0}}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,1],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"perspective","zoom":0}}}"#,
            r#"{"format":"png","camera":{"framing":"fixed","position":[0,0,1],"target":[0,0,0],"up":[0,1,0],"clipping":{"near":1,"far":1}}}"#,
        ] {
            assert!(
                RenderRequest::from_json(json)
                    .and_then(|request| request.resolve())
                    .is_err(),
            );
        }
        assert!(finite_vector([f32::NAN, 0.0, 0.0], "position", true).is_err());
    }

    /// Lighting is settled before any encoder is chosen, so these cases go
    /// through the format-free resolution.
    fn lighting_of(json: &str) -> Result<ResolvedLighting, RenderError> {
        RenderRequest::from_json(json)
            .and_then(|request| request.resolve_options())
            .map(|options| options.lighting)
    }

    #[test]
    fn point_and_spot_lights_resolve_beside_directional_lights() {
        let lighting = lighting_of(
            r#"{"lighting":{"lights":[
                {"kind":"point","position":[1,2,3],"color":[1,0.5,0],"intensity":40},
                {"kind":"directional","direction":[0,1,0],"color":[1,1,1]},
                {"kind":"spot","position":[0,0,0],"direction":[0,-2,0],"color":[1,1,1],"intensity":5,"angle":30,"penumbra":0.5},
                {"kind":"spot","position":[0,0,0],"direction":[1,0,0],"color":[1,1,1],"intensity":5}
            ]}}"#,
        )
        .expect("lights");
        assert_eq!(lighting.lights.len(), 1);
        assert_eq!(
            lighting.positional,
            vec![
                PositionalLight {
                    position: [1.0, 2.0, 3.0],
                    color: [1.0, 0.5, 0.0],
                    intensity: 40.0,
                    spot: None,
                },
                PositionalLight {
                    position: [0.0; 3],
                    color: [1.0; 3],
                    intensity: 5.0,
                    spot: Some(SpotCone {
                        direction: [0.0, -2.0, 0.0],
                        angle_degrees: 30.0,
                        penumbra: 0.5,
                    }),
                },
                PositionalLight {
                    position: [0.0; 3],
                    color: [1.0; 3],
                    intensity: 5.0,
                    spot: Some(SpotCone {
                        direction: [1.0, 0.0, 0.0],
                        angle_degrees: 60.0,
                        penumbra: 0.0,
                    }),
                },
            ]
        );
        // World-space positions convert from the caller's world; view-space
        // ones keep its unit.
        let world = RenderRequest::from_json(
            r#"{"world":{"up":"+z","forward":"-y","unit":"millimeter"},"lighting":{"space":"world","lights":[
                {"kind":"spot","position":[1000,2000,3000],"direction":[0,0,1],"color":[1,1,1],"intensity":1}]}}"#,
        )
        .and_then(|request| request.resolve_options())
        .expect("world lights")
        .lighting
        .positional[0];
        assert_vec3_near(world.position.into(), glam::Vec3::new(1.0, 3.0, -2.0));
        assert_vec3_near(
            world.spot.expect("spot").direction.into(),
            glam::Vec3::new(0.0, 1.0, 0.0),
        );
        let view = RenderRequest::from_json(
            r#"{"world":{"unit":"millimeter"},"lighting":{"lights":[
                {"kind":"point","position":[0,0,-2000],"color":[1,1,1],"intensity":1}]}}"#,
        )
        .and_then(|request| request.resolve_options())
        .expect("view lights")
        .lighting
        .positional[0];
        assert_vec3_near(view.position.into(), glam::Vec3::new(0.0, 0.0, -2.0));
        // A direction whose length overflows f32 keeps its heading.
        let huge = RenderRequest::from_json(
            r#"{"lighting":{"lights":[{"direction":[1e20,1e20,0],"color":[1,1,1]},
                {"kind":"spot","position":[0,0,0],"direction":[0,-1e30,0],"color":[1,1,1],"intensity":1}]}}"#,
        )
        .and_then(|request| request.resolve_options())
        .expect("huge directions")
        .lighting;
        assert_eq!(huge.lights[0].direction, [1.0, 1.0, 0.0]);
        assert_eq!(
            huge.positional[0].spot.expect("spot").direction,
            [0.0, -1.0, 0.0]
        );

        let point = r#"{"kind":"point","position":[0,0,0],"color":[1,1,1],"intensity":1}"#;
        let five = format!(r#"{{"lighting":{{"lights":[{}]}}}}"#, [point; 5].join(","));
        let cases = [
            (
                five.as_str(),
                "parse: lighting.lights: at most 4 point and spot lights, received 5",
            ),
            (
                r#"{"lighting":{"lights":[{"kind":"point","position":[0,1e40,0],"color":[1,1,1],"intensity":1}]}}"#,
                "parse: lighting.lights[0].position must contain three finite numbers",
            ),
            (
                r#"{"lighting":{"lights":[{"kind":"point","position":[0,0,0],"color":[1,1,1],"intensity":-1}]}}"#,
                "parse: lighting.lights[0].intensity -1 outside 0..=1000000000",
            ),
            (
                r#"{"lighting":{"lights":[{"kind":"point","position":[0,0,0],"color":[1,1,33],"intensity":1}]}}"#,
                "parse: lighting.lights[0].color channels outside 0..=32",
            ),
            (
                r#"{"lighting":{"lights":[{"kind":"spot","position":[0,0,0],"direction":[0,0,0],"color":[1,1,1],"intensity":1}]}}"#,
                "parse: lighting.lights[0].direction must be non-zero",
            ),
            (
                r#"{"lighting":{"lights":[{"kind":"spot","position":[0,0,0],"direction":[0,0,1],"color":[1,1,1],"intensity":1,"angle":91}]}}"#,
                "parse: lighting.lights[0].angle 91 outside 1..=90",
            ),
            (
                r#"{"lighting":{"lights":[{"kind":"spot","position":[0,0,0],"direction":[0,0,1],"color":[1,1,1],"intensity":1,"penumbra":2}]}}"#,
                "parse: lighting.lights[0].penumbra 2 outside 0..=1",
            ),
        ];
        for (json, expected) in cases {
            assert_eq!(
                lighting_of(json).unwrap_err().to_string(),
                expected,
                "{json}"
            );
        }
        for invalid in [
            r#"{"lighting":{"lights":[{"kind":"area","position":[0,0,0],"color":[1,1,1],"intensity":1}]}}"#,
            r#"{"lighting":{"lights":[{"kind":3,"direction":[0,0,1],"color":[1,1,1]}]}}"#,
            r#"{"lighting":{"lights":[{"kind":"point","direction":[0,0,1],"color":[1,1,1],"intensity":1}]}}"#,
            r#"{"lighting":{"lights":[{"kind":"point","position":[0,0,0],"color":[1,1,1]}]}}"#,
            r#"{"lighting":{"lights":[{"kind":"directional","position":[0,0,0],"direction":[0,0,1],"color":[1,1,1]}]}}"#,
            r#"{"lighting":{"lights":[{"kind":"spot","position":[0,0,0],"direction":[0,0,1],"color":[1,1,1],"intensity":1,"angle":null}]}}"#,
        ] {
            assert!(lighting_of(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn emitter_lights_resolve_defaults_and_overrides() {
        let lights = |json: &str| {
            RenderRequest::from_json(json)
                .and_then(|request| request.resolve_options())
                .expect("emitter lights")
                .emitter_lights
        };
        assert_eq!(lights(r#"{"format":"raw"}"#), None);
        assert_eq!(lights(r#"{"emitters":{"lights":false}}"#), None);
        assert_eq!(
            lights(r#"{"emitters":{"lights":true}}"#),
            Some(EmitterLights::default())
        );
        assert_eq!(
            lights(
                r#"{"emitters":{"lights":{"gain":10,"maxLights":2,"patchDirectionality":0.5}}}"#
            ),
            Some(EmitterLights {
                gain: 10.0,
                max_lights: 2,
                patch_directionality: 0.5,
            })
        );
        assert_eq!(
            lights(r#"{"emitters":{"lights":{}}}"#),
            Some(EmitterLights::default())
        );
        let (batch, _, _, _) = RenderImagesRequest::from_json(
            r#"{"format":"raw","emitters":{"lights":{"maxLights":0}},"views":[{"id":"a"}]}"#,
        )
        .and_then(|request| request.resolve())
        .expect("batch");
        assert_eq!(
            batch.emitter_lights.map(|lights| lights.max_lights),
            Some(0)
        );
    }

    #[test]
    fn every_spelling_of_the_studio_preset_resolves_identically() {
        let studio = ResolvedLighting::studio();
        let explicit = format!(
            r#"{{"lighting":{{"lights":[],"headlamp":{{"intensity":1.5,"rightOffset":2,"upOffset":2}},
            "ambient":{},"environment":{{"preset":"room","intensity":1,"space":"view"}},"space":"view","exposure":1}}}}"#,
            studio.ambient
        );
        for json in [
            "{}",
            r#"{"lighting":"studio"}"#,
            r#"{"lighting":{}}"#,
            r#"{"lighting":{"environment":"studio"}}"#,
            r#"{"lighting":{"environment":"room"}}"#,
            r#"{"lighting":{"environment":{"preset":"studio"}}}"#,
            &explicit,
        ] {
            assert_eq!(lighting_of(json).expect("resolve"), studio, "{json}");
        }
        // The plural request carries the same field.
        let (options, _, _, _) = RenderImagesRequest::from_json(
            r#"{"format":"png","lighting":"studio","views":[{"id":"front"}]}"#,
        )
        .expect("parse")
        .resolve()
        .expect("resolve");
        assert_eq!(options.lighting, studio);
    }

    #[test]
    fn accepts_every_rig_field_and_bound() {
        let rig = lighting_of(
            r#"{"lighting":{"lights":[{"direction":[0,0,1],"color":[0,16,32]}],"ambient":4,"environment":"none","space":"world","exposure":16}}"#,
        )
        .expect("resolve");
        assert_eq!(rig.lights.len(), 1);
        assert_eq!(rig.lights[0].direction, [0.0, 0.0, 1.0]);
        assert_eq!(rig.lights[0].color, [0.0, 16.0, 32.0]);
        assert_eq!(rig.ambient, 4.0);
        assert!(!rig.environment);
        assert_eq!(rig.space, LightingSpace::World);
        assert_eq!(rig.exposure, 16.0);

        // An empty array is an environment-only render, not an error: a lights
        // array without a headlamp replaces the studio headlamp, and the
        // unspecified fields still inherit the preset.
        let bare = lighting_of(r#"{"lighting":{"lights":[]}}"#).expect("resolve");
        assert!(bare.lights.is_empty());
        assert_eq!(bare.headlamp, None);
        assert_eq!(bare.ambient, ResolvedLighting::studio().ambient);
        assert!(bare.environment);
        assert_eq!(bare.space, LightingSpace::View);
        assert_eq!(bare.exposure, 1.0);

        // The cap itself is allowed; only exceeding it is not.
        let light = r#"{"direction":[0,1,0],"color":[1,1,1]}"#;
        let full = format!(
            r#"{{"lighting":{{"lights":[{}]}}}}"#,
            [light; MAX_LIGHTS].join(",")
        );
        assert_eq!(
            lighting_of(&full).expect("resolve").lights.len(),
            MAX_LIGHTS
        );
        assert_eq!(
            lighting_of(&format!(
                r#"{{"lighting":{{"lights":[{}]}}}}"#,
                [light; MAX_LIGHTS + 1].join(",")
            ))
            .unwrap_err()
            .to_string(),
            "parse: lighting.lights: at most 8 lights, received 9"
        );
        // Beside the headlamp one slot fewer remains.
        assert_eq!(
            lighting_of(&format!(
                r#"{{"lighting":{{"headlamp":{{}},"lights":[{}]}}}}"#,
                [light; MAX_LIGHTS].join(",")
            ))
            .unwrap_err()
            .to_string(),
            "parse: lighting.lights: at most 7 lights beside the headlamp, received 8"
        );
    }

    #[test]
    fn resolves_the_headlamp_and_analytic_environments() {
        let viewer = Headlamp::VIEWER;
        // Omitted headlamp fields keep the viewer's; zero intensity is off.
        let rig = lighting_of(r#"{"lighting":{"headlamp":{"upOffset":-1}}}"#).expect("resolve");
        assert_eq!(
            rig.headlamp,
            Some(Headlamp {
                up_offset: -1.0,
                ..viewer
            })
        );
        assert!(rig.lights.is_empty());
        assert_eq!(rig.headlamp.expect("on").direction(), [2.0, -1.0, 2.0]);
        let off = lighting_of(r#"{"lighting":{"headlamp":{"intensity":0}}}"#).expect("resolve");
        assert_eq!(off.headlamp, None);
        let both = lighting_of(
            r#"{"lighting":{"headlamp":{"intensity":3},"lights":[{"direction":[0,1,0],"color":[1,1,1]}]}}"#,
        )
        .expect("resolve");
        assert_eq!(both.headlamp.expect("on").intensity, 3.0);
        assert_eq!(both.lights.len(), 1);

        let analytic = lighting_of(
            r#"{"lighting":{"environment":{"intensity":0.5,"space":"view",
                "surround":{"zenith":1.2,"horizon":0.45,"nadir":0.15},"cards":[
                {"direction":[0.47,0.574,0.671],"size":[20,24],"radiance":30,"roundness":0.2,"featherDegrees":1.5},
                {"direction":[0,2,0],"size":[0.1,170],"radiance":4096,"roundness":1,"featherDegrees":45,"rollDegrees":-30}
            ]}}}"#,
        )
        .expect("resolve");
        assert!(analytic.environment);
        assert_eq!(analytic.environment_intensity, 0.5);
        assert_eq!(
            analytic.environment_source,
            EnvironmentSource::Analytic(AnalyticEnvironment {
                surround: EnvironmentSurround {
                    zenith: 1.2,
                    horizon: 0.45,
                    nadir: 0.15,
                },
                cards: vec![
                    EnvironmentCard {
                        direction: [0.47, 0.574, 0.671],
                        size: [20.0, 24.0],
                        radiance: 30.0,
                        roundness: 0.2,
                        feather_degrees: 1.5,
                        roll_degrees: 0.0,
                    },
                    EnvironmentCard {
                        direction: [0.0, 2.0, 0.0],
                        size: [0.1, 170.0],
                        radiance: 4096.0,
                        roundness: 1.0,
                        feather_degrees: 45.0,
                        roll_degrees: -30.0,
                    },
                ],
            })
        );
        // Either half alone is content: an omitted surround is black, and an
        // empty card list over no surround is a black environment, not the room.
        assert_eq!(
            lighting_of(r#"{"lighting":{"environment":{"cards":[]}}}"#)
                .expect("resolve")
                .environment_source,
            EnvironmentSource::Analytic(AnalyticEnvironment::default())
        );
        assert_eq!(
            lighting_of(
                r#"{"lighting":{"environment":{"surround":{"zenith":1,"horizon":0,"nadir":0}}}}"#
            )
            .expect("resolve")
            .environment_source,
            EnvironmentSource::Analytic(AnalyticEnvironment {
                surround: EnvironmentSurround {
                    zenith: 1.0,
                    ..EnvironmentSurround::default()
                },
                cards: Vec::new(),
            })
        );
        // A preset at an intensity keeps the room.
        let room = lighting_of(r#"{"lighting":{"environment":{"preset":"room","intensity":0.3}}}"#)
            .expect("resolve");
        assert_eq!(room.environment_source, EnvironmentSource::Room);
        assert_eq!(room.environment_intensity, 0.3);
        let card = r#"{"direction":[0,0,1],"size":[1,1],"radiance":1}"#;
        let full = format!(
            r#"{{"lighting":{{"environment":{{"cards":[{}]}}}}}}"#,
            [card; MAX_ENVIRONMENT_CARDS].join(",")
        );
        assert!(lighting_of(&full).is_ok());
        assert_eq!(
            lighting_of(&format!(
                r#"{{"lighting":{{"environment":{{"cards":[{}]}}}}}}"#,
                [card; MAX_ENVIRONMENT_CARDS + 1].join(",")
            ))
            .unwrap_err()
            .to_string(),
            "parse: lighting.environment.cards: at most 16 cards, received 17"
        );
    }

    #[test]
    fn rejects_every_invalid_lighting_rule_by_name() {
        let cases = [
            (
                r#"{"lighting":"neutral"}"#,
                "parse: lighting \"neutral\" not studio",
            ),
            (
                // 1e40 overflows f32 to infinity rather than failing to parse.
                r#"{"lighting":{"lights":[{"direction":[1,0,0],"color":[1,1,1]},{"direction":[0,1e40,0],"color":[1,1,1]}]}}"#,
                "parse: lighting.lights[1].direction must be finite",
            ),
            (
                r#"{"lighting":{"lights":[{"direction":[0,0,0],"color":[1,1,1]}]}}"#,
                "parse: lighting.lights[0].direction must be non-zero",
            ),
            (
                r#"{"lighting":{"lights":[{"direction":[0,0,1],"color":[1,33,1]}]}}"#,
                "parse: lighting.lights[0].color channels outside 0..=32",
            ),
            (
                r#"{"lighting":{"lights":[{"direction":[0,0,1],"color":[-1,0,0]}]}}"#,
                "parse: lighting.lights[0].color channels outside 0..=32",
            ),
            (
                r#"{"lighting":{"lights":[],"ambient":4.5}}"#,
                "parse: lighting.ambient 4.5 outside 0..=4",
            ),
            (
                r#"{"lighting":{"lights":[],"exposure":0}}"#,
                "parse: lighting.exposure 0 outside 0.01..=16",
            ),
            (
                r#"{"lighting":{"lights":[],"exposure":16.5}}"#,
                "parse: lighting.exposure 16.5 outside 0.01..=16",
            ),
            (
                r#"{"lighting":{"lights":[],"environment":"hdr"}}"#,
                "parse: lighting.environment \"hdr\" not studio/room/none",
            ),
            (
                r#"{"lighting":{"lights":[],"space":"object"}}"#,
                "parse: lighting.space \"object\" not view/world",
            ),
            (
                r#"{"lighting":{"headlamp":{"intensity":33}}}"#,
                "parse: lighting.headlamp.intensity 33 outside 0..=32",
            ),
            (
                r#"{"lighting":{"headlamp":{"rightOffset":65}}}"#,
                "parse: lighting.headlamp.rightOffset 65 outside -64..=64",
            ),
            (
                r#"{"lighting":{"headlamp":{"upOffset":1e40}}}"#,
                "parse: lighting.headlamp.upOffset inf outside -64..=64",
            ),
            (
                r#"{"lighting":{"environment":{"preset":"room","intensity":17}}}"#,
                "parse: lighting.environment.intensity 17 outside 0..=16",
            ),
            (
                // Today's content-free object used to mean the room.
                r#"{"lighting":{"environment":{"intensity":1}}}"#,
                "parse: lighting.environment must state its content: preset, surround or cards",
            ),
            (
                r#"{"lighting":{"environment":{}}}"#,
                "parse: lighting.environment must state its content: preset, surround or cards",
            ),
            (
                r#"{"lighting":{"environment":{"preset":"room","cards":[]}}}"#,
                "parse: lighting.environment.preset cannot be combined with surround or cards",
            ),
            (
                r#"{"lighting":{"environment":{"preset":"hdr"}}}"#,
                "parse: lighting.environment.preset \"hdr\" not studio/room",
            ),
            (
                r#"{"lighting":{"environment":{"preset":"room","space":"world"}}}"#,
                "parse: lighting.environment.space \"world\" not view",
            ),
            (
                r#"{"lighting":{"environment":{"surround":{"zenith":-1,"horizon":0,"nadir":0}}}}"#,
                "parse: lighting.environment.surround.zenith -1 outside 0..=4096",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,0],"size":[1,1],"radiance":1}]}}}"#,
                "parse: lighting.environment.cards[0].direction must be non-zero",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,1e40,0],"size":[1,1],"radiance":1}]}}}"#,
                "parse: lighting.environment.cards[0].direction must be finite",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,1],"radiance":1,"rollDegrees":-1e40}]}}}"#,
                "parse: lighting.environment.cards[0].rollDegrees must be finite",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,1],"radiance":1e40}]}}}"#,
                "parse: lighting.environment.cards[0].radiance inf outside 0..=4096",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[0.05,1],"radiance":1}]}}}"#,
                "parse: lighting.environment.cards[0].size width 0.05 outside 0.1..=170",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,171],"radiance":1}]}}}"#,
                "parse: lighting.environment.cards[0].size height 171 outside 0.1..=170",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,1],"radiance":4097}]}}}"#,
                "parse: lighting.environment.cards[0].radiance 4097 outside 0..=4096",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,1],"radiance":1,"roundness":1.5}]}}}"#,
                "parse: lighting.environment.cards[0].roundness 1.5 outside 0..=1",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,1],"radiance":1,"featherDegrees":46}]}}}"#,
                "parse: lighting.environment.cards[0].featherDegrees 46 outside 0..=45",
            ),
        ];
        for (json, expected) in cases {
            let message = lighting_of(json).unwrap_err().to_string();
            assert_eq!(message, expected, "{json}");
        }
        // An explicit null is not an omitted field: it must not take the default.
        for field in ["roundness", "featherDegrees", "rollDegrees"] {
            let json = format!(
                r#"{{"lighting":{{"environment":{{"cards":[{{"direction":[0,0,1],"size":[1,1],"radiance":1,"{field}":null}}]}}}}}}"#
            );
            assert!(lighting_of(&json).is_err(), "{json}");
        }
        // Any nonzero finite direction is admitted, however small or large.
        for direction in [
            "[0,0,1e-7]",
            "[0,0,1e-30]",
            "[0,0,1e20]",
            "[1e38,1e38,1e38]",
        ] {
            let json = format!(
                r#"{{"lighting":{{"environment":{{"cards":[{{"direction":{direction},"size":[1,1],"radiance":1}}]}}}}}}"#
            );
            assert!(lighting_of(&json).is_ok(), "{json}");
        }
        // Non-finite values that arrive as JSON numbers rather than null.
        for value in [f32::NAN, f32::INFINITY] {
            for json in [
                format!(r#"{{"lighting":{{"lights":[],"ambient":{value}}}}}"#),
                format!(r#"{{"lighting":{{"lights":[],"exposure":{value}}}}}"#),
            ] {
                assert!(lighting_of(&json).is_err(), "{json}");
            }
        }
    }

    #[test]
    fn unknown_lighting_keys_name_the_offending_field() {
        // Untagged serde would report "did not match any variant" here.
        for (json, fragment) in [
            (
                r#"{"lighting":{"lights":[{"direction":[0,0,1],"colour":[1,1,1]}]}}"#,
                "unknown field `colour`",
            ),
            (
                r#"{"lighting":{"lights":[],"tone":"aces"}}"#,
                "unknown field `tone`",
            ),
            (r#"{"lighting":42}"#, "invalid type"),
            (
                r#"{"lighting":{"headlamp":{"leftOffset":1}}}"#,
                "unknown field `leftOffset`",
            ),
            (
                r#"{"lighting":{"environment":{"card":[]}}}"#,
                "unknown field `card`",
            ),
            (
                r#"{"lighting":{"environment":{"cards":[{"direction":[0,0,1],"size":[1,1],"radiance":1,"form":"circle"}]}}}"#,
                "unknown field `form`",
            ),
            (
                // Placed cards are gone: angular cards only.
                r#"{"lighting":{"environment":{"cards":[{"position":[0,0,1],"size":[1,1],"radiance":1}]}}}"#,
                "unknown field `position`",
            ),
            (
                r#"{"lighting":{"environment":{"surround":{"zenith":1,"horizon":0,"nadir":0,"sky":1}}}}"#,
                "unknown field `sky`",
            ),
        ] {
            let error = RenderRequest::from_json(json).unwrap_err().to_string();
            assert!(error.starts_with("parse: options: "), "{error}");
            assert!(error.contains(fragment), "{error}");
        }
    }

    #[test]
    fn rejects_non_finite_views_labels_and_common_values() {
        for label in ["", " ", &"x".repeat(65)] {
            assert!(validate_optional_label(Some(label), "label").is_err());
        }
        let png = || Some("png".to_owned());
        for request in [
            RenderRequest {
                format: png(),
                line_width: Some(f32::NAN),
                ..Default::default()
            },
            RenderRequest {
                format: png(),
                quality: Some(f32::INFINITY),
                ..Default::default()
            },
            RenderRequest {
                format: png(),
                background: Some(BackgroundRequest::Color([0.0, 0.0, f32::NAN, 1.0])),
                ..Default::default()
            },
        ] {
            assert!(request.resolve().is_err());
        }
    }
}
