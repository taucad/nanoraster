//! Implicit surfaces: a signed-distance function in caller-supplied WGSL,
//! sphere-traced inside its bounding box into the same colour, depth and AO
//! targets the glTF surfaces draw to. The caller's source is compiled
//! unmodified between NanoRaster's own static shader parts; the surface is
//! then lit, occluded, tone-mapped and encoded exactly like a mesh, and a
//! section plane that opens it draws a cap in the surface's colour.
//!
//! One surface per scene, opaque; edge lines and emitters do not apply to it.
//! It casts the ground shadow from a heightfield of vertical rays
//! (`ground_trace.rs`), never from its box.

use std::hash::{Hash, Hasher};

use glam::{Mat4, Vec3};
use serde::Deserialize;
use wgpu::util::DeviceExt;

use crate::glb::{self, MODE_TRIANGLES, Material, MeshAsset, MeshInstance, Primitive};

/// Hard ceiling of `maxSteps`: the cost of one pixel is at most this many
/// `sdf` evaluations per march (the colour pass and the AO pass each march).
pub(crate) const MAX_STEPS: u32 = 1024;
const DEFAULT_STEPS: u32 = 256;
/// Most bisections of a crossed bracket: 24 halvings reach `f32` precision.
pub(crate) const MAX_BISECTIONS: u32 = 24;
const DEFAULT_BISECTIONS: u32 = 12;
/// Largest accepted source, in bytes.
const MAX_SOURCE_BYTES: usize = 1 << 20;
const UNIFORM_FLOATS: usize = 52;
/// Image slots of `implicit_head.wgsl`.
pub(crate) const MAX_IMAGES: usize = 4;
const MAX_IMAGE_2D_SIDE: u32 = 4096;
const MAX_IMAGE_3D_SIDE: u32 = 256;
/// Texel bytes across all images of one surface.
const MAX_IMAGE_BYTES: usize = 64 << 20;
/// Names a caller's source may not declare an attribute with: an entry point
/// or a resource binding would claim part of NanoRaster's pipeline.
const RESERVED_ATTRIBUTES: [&str; 5] = ["vertex", "fragment", "compute", "group", "binding"];

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConstantMaterial {
    #[serde(default = "default_color")]
    color: [f32; 3],
    #[serde(default = "default_roughness")]
    roughness: f32,
    #[serde(default)]
    metallic: f32,
}

fn default_color() -> [f32; 3] {
    [0.8; 3]
}

fn default_roughness() -> f32 {
    0.5
}

impl Default for ConstantMaterial {
    fn default() -> Self {
        Self {
            color: default_color(),
            roughness: default_roughness(),
            metallic: 0.0,
        }
    }
}

/// What a ray that runs out of steps draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Unresolved {
    /// Nothing: the pixel shows what lies behind the surface's box.
    #[default]
    Background,
    /// The surface where a search of the rest of the ray finds a sign
    /// change, or else at the ray's closest approach.
    Surface,
}

/// How the march resolves crossings, unresolved rays and normals.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MarchRequest {
    bisections: Option<u32>,
    #[serde(default)]
    unresolved: Unresolved,
    relaxation: Option<f32>,
    normal_offset: Option<f32>,
    /// The source defines `fn gradient(p: vec3f) -> vec4f` for normals.
    #[serde(default)]
    gradient: bool,
}

/// Texel formats an image may have. All five filter on every WebGPU device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub(crate) enum ImageFormat {
    #[serde(rename = "r8unorm")]
    R8Unorm,
    #[serde(rename = "rgba8unorm")]
    Rgba8Unorm,
    #[serde(rename = "rgba8unorm-srgb")]
    Rgba8UnormSrgb,
    #[serde(rename = "r16float")]
    R16Float,
    #[serde(rename = "rgba16float")]
    Rgba16Float,
}

impl ImageFormat {
    fn bytes_per_texel(self) -> usize {
        match self {
            Self::R8Unorm => 1,
            Self::R16Float => 2,
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb => 4,
            Self::Rgba16Float => 8,
        }
    }

    fn wgpu(self) -> wgpu::TextureFormat {
        match self {
            Self::R8Unorm => wgpu::TextureFormat::R8Unorm,
            Self::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
            Self::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            Self::R16Float => wgpu::TextureFormat::R16Float,
            Self::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ImageDimension {
    #[serde(rename = "2d")]
    D2,
    #[serde(rename = "3d")]
    D3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ImageFilter {
    Nearest,
    #[default]
    Linear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ImageAddress {
    #[default]
    Clamp,
    Repeat,
    Mirror,
}

/// One image as the façade describes it; its texels follow the JSON.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImageRequest {
    dimension: ImageDimension,
    format: ImageFormat,
    size: Vec<u32>,
    #[serde(default)]
    filter: ImageFilter,
    #[serde(default)]
    address: ImageAddress,
}

/// One validated image of an implicit surface.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImplicitImage {
    dimension: ImageDimension,
    format: ImageFormat,
    size: [u32; 3],
    filter: ImageFilter,
    address: ImageAddress,
    texels: Vec<u8>,
}

/// The request shape of one implicit surface, as the façade serialises it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImplicitRequest {
    wgsl: String,
    bounds: Bounds,
    /// Column-major local-to-world matrix; identity when absent.
    transform: Option<[f32; 16]>,
    /// Values for the source's `override` declarations, by name.
    #[serde(default)]
    parameters: std::collections::BTreeMap<String, f64>,
    material: Option<ConstantMaterial>,
    max_steps: Option<u32>,
    step_scale: Option<f32>,
    hit_distance: Option<f32>,
    #[serde(default)]
    march: MarchRequest,
    #[serde(default)]
    images: Vec<ImageRequest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SourceRequest {
    implicit: ImplicitRequest,
}

/// One validated implicit surface.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImplicitSurface {
    wgsl: String,
    /// Whether the source defines `material`, which then shades it; the
    /// constant material shades a source without one.
    source_material: bool,
    /// Whether the source's `gradient` gives the normal where it is valid.
    source_gradient: bool,
    parameters: Vec<(String, f64)>,
    uniform: [f32; UNIFORM_FLOATS],
    images: Vec<ImplicitImage>,
    /// Identity of the compiled pipelines: source, parameter values and the
    /// material and gradient routes. Everything else is a uniform or a bound resource.
    pub(crate) pipeline_key: u64,
}

/// True when `bytes` is an implicit-surface source rather than a GLB: the
/// façade sends it as UTF-8 JSON, and a GLB starts with the `glTF` magic.
pub(crate) fn is_implicit_source(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .find(|byte| !byte.is_ascii_whitespace())
        .is_some_and(|byte| *byte == b'{')
}

fn identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The source's words and punctuation, comments skipped (block comments
/// nest, as WGSL's do). Enough to find declarations and attributes; the
/// compiler checks everything else.
fn tokens(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
        } else if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            let mut depth = 1;
            index += 2;
            while index < bytes.len() && depth > 0 {
                if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                    depth += 1;
                    index += 1;
                } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    depth -= 1;
                    index += 1;
                }
                index += 1;
            }
        } else if byte.is_ascii_alphanumeric() || byte == b'_' {
            // A word or a number, whole: `@id(12)` keeps its 12.
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            tokens.push(&source[start..index]);
        } else if byte.is_ascii_whitespace() || !byte.is_ascii() {
            index += 1;
        } else {
            tokens.push(&source[index..=index]);
            index += 1;
        }
    }
    tokens
}

/// Whether the token stream declares a function called `name`.
fn declares_function(tokens: &[&str], name: &str) -> bool {
    tokens.windows(2).any(|pair| pair == ["fn", name])
}

/// The first attribute that would make the source own an entry point or a
/// binding, if any.
fn reserved_attribute<'a>(tokens: &[&'a str]) -> Option<&'a str> {
    tokens
        .windows(2)
        .find(|pair| pair[0] == "@" && RESERVED_ATTRIBUTES.contains(&pair[1]))
        .map(|pair| pair[1])
}

/// The first module-scope-looking declaration under the reserved prefix.
fn reserved_declaration<'a>(tokens: &[&'a str]) -> Option<&'a str> {
    tokens.iter().enumerate().find_map(|(index, token)| {
        if !matches!(
            *token,
            "fn" | "struct" | "const" | "override" | "alias" | "var"
        ) {
            return None;
        }
        let mut name = index + 1;
        // `var<private> name`: the name follows the address space.
        if *token == "var" && tokens.get(name) == Some(&"<") {
            name += tokens[name..].iter().position(|t| *t == ">")? + 1;
        }
        tokens
            .get(name)
            .copied()
            .filter(|name| name.starts_with("nr_"))
    })
}

/// The `@id` of each `override` that declares one, by name: a pipeline
/// constant reaches such an override only under its id.
fn override_ids<'a>(tokens: &[&'a str]) -> Vec<(&'a str, u32)> {
    let mut ids = Vec::new();
    for (index, window) in tokens.windows(5).enumerate() {
        if window[..3] != ["@", "id", "("] || window[4] != ")" {
            continue;
        }
        let digits = window[3].trim_end_matches(['u', 'i']);
        let id = match digits
            .strip_prefix("0x")
            .or_else(|| digits.strip_prefix("0X"))
        {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => digits.parse::<u32>().ok(),
        };
        // The declaration ends at its name, after any other attributes.
        let rest = &tokens[index + 5..];
        let name = rest
            .iter()
            .take_while(|token| **token != ";")
            .position(|token| *token == "override")
            .and_then(|at| rest.get(at + 1));
        if let (Some(id), Some(name)) = (id, name) {
            ids.push((*name, id));
        }
    }
    ids
}

/// Split the façade's source into its JSON and the image texels that follow
/// it. JSON text never holds a raw NUL, so the first one is the boundary.
fn split_source(bytes: &[u8]) -> (&[u8], &[u8]) {
    match bytes.iter().position(|byte| *byte == 0) {
        Some(boundary) => (&bytes[..boundary], &bytes[boundary + 1..]),
        None => (bytes, &[]),
    }
}

fn parse_images(
    requests: Vec<ImageRequest>,
    mut texels: &[u8],
) -> Result<Vec<ImplicitImage>, String> {
    if requests.len() > MAX_IMAGES {
        return Err(format!("implicit.images holds at most {MAX_IMAGES} images"));
    }
    let mut total = 0usize;
    let mut images = Vec::with_capacity(requests.len());
    for (index, request) in requests.into_iter().enumerate() {
        let (axes, side) = match request.dimension {
            ImageDimension::D2 => (2, MAX_IMAGE_2D_SIDE),
            ImageDimension::D3 => (3, MAX_IMAGE_3D_SIDE),
        };
        if request.size.len() != axes || request.size.iter().any(|s| !(1..=side).contains(s)) {
            return Err(format!(
                "implicit.images[{index}].size must hold {axes} sides from 1 to {side}"
            ));
        }
        let size = [
            request.size[0],
            request.size[1],
            request.size.get(2).copied().unwrap_or(1),
        ];
        let length =
            size.iter().map(|s| *s as usize).product::<usize>() * request.format.bytes_per_texel();
        total += length;
        if total > MAX_IMAGE_BYTES {
            return Err(format!(
                "implicit.images hold more than {MAX_IMAGE_BYTES} bytes of texels"
            ));
        }
        if texels.len() < length {
            return Err(format!(
                "implicit.images[{index}].texels must hold {length} bytes"
            ));
        }
        let (own, rest) = texels.split_at(length);
        texels = rest;
        images.push(ImplicitImage {
            dimension: request.dimension,
            format: request.format,
            size,
            filter: request.filter,
            address: request.address,
            texels: own.to_vec(),
        });
    }
    if !texels.is_empty() {
        return Err("implicit.images: texels left over after the last image".into());
    }
    Ok(images)
}

impl ImplicitSurface {
    /// Parse and validate the façade's implicit-surface source, then build the
    /// scene that carries it: one opaque box primitive, so camera fitting,
    /// clipping planes and AO see the surface's bounds like any mesh's.
    pub(crate) fn parse_scene(bytes: &[u8]) -> Result<glb::Scene, String> {
        let (json, texels) = split_source(bytes);
        let request: SourceRequest =
            serde_json::from_slice(json).map_err(|error| format!("implicit surface: {error}"))?;
        let request = request.implicit;
        if request.wgsl.len() > MAX_SOURCE_BYTES {
            return Err(format!(
                "implicit.wgsl is {} bytes; the limit is {MAX_SOURCE_BYTES}",
                request.wgsl.len()
            ));
        }
        let tokens = tokens(&request.wgsl);
        if !declares_function(&tokens, "sdf") {
            return Err("implicit.wgsl must define `fn sdf(p: vec3f) -> f32`".into());
        }
        if let Some(attribute) = reserved_attribute(&tokens) {
            return Err(format!(
                "implicit.wgsl may not use `@{attribute}`: NanoRaster owns the entry points and bindings"
            ));
        }
        if let Some(name) = reserved_declaration(&tokens) {
            return Err(format!(
                "implicit.wgsl may not declare `{name}`: the `nr_` prefix is NanoRaster's"
            ));
        }
        let min = Vec3::from_array(request.bounds.min);
        let max = Vec3::from_array(request.bounds.max);
        if !(min.is_finite() && max.is_finite() && min.cmplt(max).all()) {
            return Err("implicit.bounds must be finite with min below max on every axis".into());
        }
        let model = request
            .transform
            .map_or(Mat4::IDENTITY, |m| Mat4::from_cols_array(&m));
        if !(model.is_finite() && model.determinant().abs() > f32::MIN_POSITIVE) {
            return Err("implicit.transform must be finite and invertible".into());
        }
        let max_steps = request.max_steps.unwrap_or(DEFAULT_STEPS);
        if !(1..=MAX_STEPS).contains(&max_steps) {
            return Err(format!("implicit.maxSteps must be from 1 to {MAX_STEPS}"));
        }
        let step_scale = request.step_scale.unwrap_or(1.0);
        if !(step_scale > 0.0 && step_scale <= 1.0) {
            return Err("implicit.stepScale must be above 0 and at most 1".into());
        }
        let diagonal = (max - min).length();
        let hit_distance = request.hit_distance.unwrap_or(diagonal * 1e-4);
        if !(hit_distance > 0.0 && hit_distance.is_finite()) {
            return Err("implicit.hitDistance must be a positive finite number".into());
        }
        let march = request.march;
        let bisections = march.bisections.unwrap_or(DEFAULT_BISECTIONS);
        if bisections > MAX_BISECTIONS {
            return Err(format!(
                "implicit.march.bisections must be from 0 to {MAX_BISECTIONS}"
            ));
        }
        let relaxation = march.relaxation.unwrap_or(1.0);
        if !(1.0..2.0).contains(&relaxation) {
            return Err("implicit.march.relaxation must be at least 1 and below 2".into());
        }
        let normal_offset = march.normal_offset.unwrap_or(2.0 * hit_distance);
        if !(normal_offset > 0.0 && normal_offset.is_finite()) {
            return Err("implicit.march.normalOffset must be a positive finite number".into());
        }
        // JSON carries no non-finite number, so every value is finite.
        for name in request.parameters.keys() {
            if !identifier(name) || name.starts_with("nr_") {
                return Err(format!(
                    "implicit.parameters: `{name}` is not a WGSL identifier a source may declare"
                ));
            }
        }
        // The source's own `material` always wins; the option shades a
        // source that has none.
        let source_material = declares_function(&tokens, "material");
        if march.gradient && !declares_function(&tokens, "gradient") {
            return Err(
                "implicit.march.gradient needs the source to define `fn gradient(p: vec3f) -> vec4f`"
                    .into(),
            );
        }
        let constant = request.material.unwrap_or_default();
        if !(constant.color.iter().all(|c| c.is_finite() && *c >= 0.0)
            && (0.0..=1.0).contains(&constant.roughness)
            && (0.0..=1.0).contains(&constant.metallic))
        {
            return Err("implicit.material: colour must be non-negative, roughness and metallic within 0 to 1".into());
        }
        let images = parse_images(request.images, texels)?;

        let mut uniform = [0f32; UNIFORM_FLOATS];
        uniform[..16].copy_from_slice(&model.to_cols_array());
        uniform[16..32].copy_from_slice(&model.inverse().to_cols_array());
        uniform[32..35].copy_from_slice(&min.to_array());
        uniform[35] = f32::from_bits(max_steps);
        uniform[36..39].copy_from_slice(&max.to_array());
        uniform[39] = step_scale;
        uniform[40..43].copy_from_slice(&constant.color);
        uniform[43] = constant.roughness;
        uniform[44] = constant.metallic;
        uniform[45] = hit_distance;
        uniform[46] = normal_offset;
        uniform[47] = f32::from_bits(bisections);
        uniform[48] = relaxation;
        uniform[49] = f32::from_bits(u32::from(march.unresolved == Unresolved::Surface));

        // A name keys its override, or the override's `@id` when it has one.
        let ids = override_ids(&tokens);
        let parameters: Vec<(String, f64)> = request
            .parameters
            .into_iter()
            .map(
                |(name, value)| match ids.iter().find(|(declared, _)| *declared == name) {
                    Some((_, id)) => (id.to_string(), value),
                    None => (name, value),
                },
            )
            .collect();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        request.wgsl.hash(&mut hasher);
        source_material.hash(&mut hasher);
        march.gradient.hash(&mut hasher);
        for (name, value) in &parameters {
            name.hash(&mut hasher);
            value.to_bits().hash(&mut hasher);
        }
        let surface = Self {
            wgsl: request.wgsl,
            source_material,
            source_gradient: march.gradient,
            parameters,
            uniform,
            images,
            pipeline_key: hasher.finish(),
        };

        // The bounding box, wound counter-clockwise seen from outside.
        let corner = |index: usize| {
            [
                if index & 1 == 0 { min.x } else { max.x },
                if index & 2 == 0 { min.y } else { max.y },
                if index & 4 == 0 { min.z } else { max.z },
            ]
        };
        let positions: Vec<f32> = (0..8).flat_map(corner).collect();
        let normals: Vec<f32> = (0..8)
            .flat_map(|index| {
                (Vec3::from_array(corner(index)) - (min + max) * 0.5)
                    .normalize_or(Vec3::Z)
                    .to_array()
            })
            .collect();
        #[rustfmt::skip]
        let mut indices = vec![
            0, 2, 1, 1, 2, 3, // -z
            4, 5, 6, 5, 7, 6, // +z
            0, 1, 4, 1, 5, 4, // -y
            2, 6, 3, 3, 6, 7, // +y
            0, 4, 2, 2, 4, 6, // -x
            1, 3, 5, 3, 7, 5, // +x
        ];
        // A reflection turns the box inside out on screen: reverse each
        // triangle so the culled faces stay the ones toward the camera.
        if model.determinant() < 0.0 {
            for triangle in indices.as_chunks_mut::<3>().0 {
                triangle.swap(1, 2);
            }
        }
        let mut world_min = Vec3::splat(f32::INFINITY);
        let mut world_max = Vec3::splat(f32::NEG_INFINITY);
        for index in 0..8 {
            let point = model.transform_point3(Vec3::from_array(corner(index)));
            if !point.is_finite() {
                return Err("implicit.transform must keep the bounds finite".into());
            }
            world_min = world_min.min(point);
            world_max = world_max.max(point);
        }
        Ok(glb::Scene {
            meshes: vec![MeshAsset {
                source_index: 0,
                primitives: vec![Primitive {
                    source_index: 0,
                    mode: MODE_TRIANGLES,
                    positions,
                    normals,
                    surface_attributes: Vec::new(),
                    indices,
                    material: Material::default(),
                }],
                manifold: None,
            }],
            instances: vec![MeshInstance {
                source_node_index: 0,
                mesh_index: 0,
                model,
                normal_matrix: model.inverse().transpose(),
            }],
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: Some((world_min.to_array(), world_max.to_array())),
            implicit: Some(std::sync::Arc::new(surface)),
        })
    }

    /// The surface's group: its uniform block, its images (a placeholder in
    /// every unused slot) and their samplers.
    pub(crate) fn bind_group(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> wgpu::BindGroup {
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("implicit surface"),
            // The `nr_Implicit` uniform block of `implicit_head.wgsl`.
            contents: bytemuck::cast_slice(&self.uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let texture = |label, dimension, format, size: [u32; 3], texels: &[u8]| {
            device
                .create_texture_with_data(
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0],
                            height: size[1],
                            depth_or_array_layers: size[2],
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    texels,
                )
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let placeholder = |dimension| {
            texture(
                "implicit image placeholder",
                dimension,
                wgpu::TextureFormat::Rgba8Unorm,
                [1; 3],
                &[0, 0, 0, 0],
            )
        };
        let mut views_2d = Vec::with_capacity(MAX_IMAGES);
        let mut views_3d = Vec::with_capacity(MAX_IMAGES);
        let mut samplers = Vec::with_capacity(MAX_IMAGES);
        for slot in 0..MAX_IMAGES {
            let image = self.images.get(slot);
            let (filter, address) = image
                .map_or((ImageFilter::Linear, ImageAddress::Clamp), |image| {
                    (image.filter, image.address)
                });
            let own = |dimension| {
                image
                    .filter(|image| image.dimension == dimension)
                    .map(|image| {
                        texture(
                            "implicit image",
                            match dimension {
                                ImageDimension::D2 => wgpu::TextureDimension::D2,
                                ImageDimension::D3 => wgpu::TextureDimension::D3,
                            },
                            image.format.wgpu(),
                            image.size,
                            &image.texels,
                        )
                    })
            };
            views_2d.push(
                own(ImageDimension::D2).unwrap_or_else(|| placeholder(wgpu::TextureDimension::D2)),
            );
            views_3d.push(
                own(ImageDimension::D3).unwrap_or_else(|| placeholder(wgpu::TextureDimension::D3)),
            );
            let filter = match filter {
                ImageFilter::Nearest => wgpu::FilterMode::Nearest,
                ImageFilter::Linear => wgpu::FilterMode::Linear,
            };
            let address = match address {
                ImageAddress::Clamp => wgpu::AddressMode::ClampToEdge,
                ImageAddress::Repeat => wgpu::AddressMode::Repeat,
                ImageAddress::Mirror => wgpu::AddressMode::MirrorRepeat,
            };
            samplers.push(device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("implicit image"),
                address_mode_u: address,
                address_mode_v: address,
                address_mode_w: address,
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            }));
        }
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }];
        for (slot, view) in views_2d.iter().chain(&views_3d).enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 1 + slot as u32,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        for (slot, sampler) in samplers.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 1 + 2 * MAX_IMAGES as u32 + slot as u32,
                resource: wgpu::BindingResource::Sampler(sampler),
            });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("implicit surface"),
            layout,
            entries: &entries,
        })
    }
}

/// The group layout of `nr_implicit` and the images, and the pipeline layout
/// that puts it between the mesh path's frame and object groups.
pub(crate) fn layouts(
    device: &wgpu::Device,
    frame: &wgpu::BindGroupLayout,
    object: &wgpu::BindGroupLayout,
) -> (wgpu::BindGroupLayout, wgpu::PipelineLayout) {
    let mut entries = vec![wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }];
    for slot in 0..2 * MAX_IMAGES {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 1 + slot as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: if slot < MAX_IMAGES {
                    wgpu::TextureViewDimension::D2
                } else {
                    wgpu::TextureViewDimension::D3
                },
                multisampled: false,
            },
            count: None,
        });
    }
    for slot in 0..MAX_IMAGES {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 1 + 2 * MAX_IMAGES as u32 + slot as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    let group = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("implicit surface"),
        entries: &entries,
    });
    let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("implicit surface"),
        bind_group_layouts: &[Some(frame), Some(&group), Some(object)],
        immediate_size: 0,
    });
    (group, pipeline)
}

/// The pipelines one implicit surface draws with: its colour into the HDR
/// surface target, its view depth and normal into the AO targets, and (on the
/// first view with clipped surfaces) its section cap in the display pass.
pub(crate) struct ImplicitPipelines {
    module: wgpu::ShaderModule,
    constants: Vec<(String, f64)>,
    pub(crate) surface: wgpu::RenderPipeline,
    pub(crate) ao_depth: wgpu::RenderPipeline,
    pub(crate) cap: Option<wgpu::RenderPipeline>,
    /// The ground trace (`ground_trace.rs`), built for the first ground.
    pub(crate) ground: Option<wgpu::RenderPipeline>,
}

/// Formats and states of the targets the implicit pipelines draw into.
pub(crate) struct ImplicitTargets {
    pub(crate) hdr: wgpu::TextureFormat,
    pub(crate) depth: wgpu::TextureFormat,
    pub(crate) ao_normal: wgpu::TextureFormat,
}

/// The whole shader text of `surface`: the caller's source first, so a
/// compiler's line and column are the caller's own (WGSL's module-scope
/// declarations are order-free), then NanoRaster's static parts.
fn module_source(surface: &ImplicitSurface) -> String {
    [
        surface.wgsl.as_str(),
        "\n",
        include_str!("implicit_head.wgsl"),
        include_str!("lighting.wgsl"),
        if surface.source_material {
            include_str!("implicit_material_source.wgsl")
        } else {
            include_str!("implicit_material_constant.wgsl")
        },
        if surface.source_gradient {
            include_str!("implicit_gradient_source.wgsl")
        } else {
            include_str!("implicit_gradient_taps.wgsl")
        },
        include_str!("implicit_tail.wgsl"),
    ]
    .concat()
}

/// What every pipeline of one surface shares.
struct Stage<'a> {
    device: &'a wgpu::Device,
    layout: &'a wgpu::PipelineLayout,
    module: &'a wgpu::ShaderModule,
    constants: &'a [(String, f64)],
}

fn pipeline(
    stage: &Stage<'_>,
    label: &str,
    entry: &str,
    targets: &[Option<wgpu::ColorTargetState>],
    depth: Option<wgpu::DepthStencilState>,
) -> wgpu::RenderPipeline {
    let Stage {
        device,
        layout,
        module,
        constants,
    } = *stage;
    let constants: Vec<(&str, f64)> = constants
        .iter()
        .map(|(name, value)| (name.as_str(), *value))
        .collect();
    let position = wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("nr_vs_implicit"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            buffers: &[Some(position)],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets,
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            // Back faces: the ray is known where it leaves the box, and the
            // camera may stand inside it.
            cull_mode: Some(wgpu::Face::Front),
            ..Default::default()
        },
        depth_stencil: depth,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl ImplicitPipelines {
    /// Compile `surface` between the static shader parts.
    pub(crate) fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        surface: &ImplicitSurface,
        targets: &ImplicitTargets,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("implicit surface"),
            source: wgpu::ShaderSource::Wgsl(module_source(surface).into()),
        });
        let constants = surface.parameters.clone();
        let depth = wgpu::DepthStencilState {
            format: targets.depth,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        };
        let stage = Stage {
            device,
            layout,
            module: &module,
            constants: &constants,
        };
        let surface_pipeline = pipeline(
            &stage,
            "implicit surface",
            "nr_fs_implicit",
            &[Some(wgpu::ColorTargetState {
                format: targets.hdr,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            Some(depth.clone()),
        );
        let ao_depth = pipeline(
            &stage,
            "implicit surface AO depth",
            "nr_fs_implicit_ao_depth",
            &[
                Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R32Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
                Some(wgpu::ColorTargetState {
                    format: targets.ao_normal,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
            ],
            Some(depth),
        );
        Self {
            module,
            constants,
            surface: surface_pipeline,
            ao_depth,
            cap: None,
            ground: None,
        }
    }

    /// Compile the cap pipeline once: as the mesh cap, it blends over the
    /// display transform's HDR target and depth-tests against the surfaces.
    pub(crate) fn ensure_cap(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        targets: &ImplicitTargets,
    ) {
        if self.cap.is_some() {
            return;
        }
        let stage = Stage {
            device,
            layout,
            module: &self.module,
            constants: &self.constants,
        };
        self.cap = Some(pipeline(
            &stage,
            "implicit section cap",
            "nr_fs_implicit_cap",
            &[Some(wgpu::ColorTargetState {
                format: targets.hdr,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            Some(wgpu::DepthStencilState {
                format: targets.depth,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
        ));
    }

    /// Compile the ground trace's pipeline once, on the first view with a
    /// ground: each fragment writes its ray's hit, with no depth test.
    pub(crate) fn ensure_ground(&mut self, device: &wgpu::Device, layout: &wgpu::PipelineLayout) {
        if self.ground.is_some() {
            return;
        }
        let stage = Stage {
            device,
            layout,
            module: &self.module,
            constants: &self.constants,
        };
        self.ground = Some(pipeline(
            &stage,
            "implicit ground trace",
            "nr_fs_implicit_ground",
            &[Some(wgpu::ColorTargetState {
                format: crate::ground_trace::FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            None,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(implicit: &str) -> Vec<u8> {
        format!(r#"{{"implicit":{implicit}}}"#).into_bytes()
    }

    const SPHERE: &str = r#""wgsl":"fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }","bounds":{"min":[-1,-1,-1],"max":[1,1,1]}"#;

    fn parse(implicit: &str) -> Result<glb::Scene, String> {
        ImplicitSurface::parse_scene(&source(implicit))
    }

    #[test]
    fn a_sphere_becomes_one_box_with_its_bounds() {
        let scene = parse(&format!("{{{SPHERE}}}")).expect("valid");
        assert_eq!(scene.meshes[0].primitives[0].indices.len(), 36);
        assert_eq!(scene.bounds, Some(([-1.0; 3], [1.0; 3])));
        let surface = scene.implicit.expect("implicit");
        assert!(!surface.source_material);
        assert!(surface.images.is_empty());
    }

    #[test]
    fn json_and_glb_sources_are_told_apart() {
        assert!(is_implicit_source(b"  {\"implicit\":{}}"));
        assert!(!is_implicit_source(b"glTF\x02\0\0\0"));
    }

    #[test]
    fn comments_hide_declarations_and_attributes() {
        let tokens = tokens("// fn sdf\n/* fn material /* @vertex */ */ fn other() {}");
        assert!(!declares_function(&tokens, "sdf"));
        assert!(!declares_function(&tokens, "material"));
        assert!(reserved_attribute(&tokens).is_none());
        assert!(declares_function(&tokens, "other"));
    }

    #[test]
    fn entry_points_bindings_and_reserved_names_are_refused() {
        for (wgsl, expected) in [
            (
                "@fragment fn f() {} fn sdf(p: vec3f) -> f32 { return 0.0; }",
                "@fragment",
            ),
            (
                "@ vertex fn f() {} fn sdf(p: vec3f) -> f32 { return 0.0; }",
                "@vertex",
            ),
            (
                "@group(0) @binding(0) var<uniform> u: f32; fn sdf(p: vec3f) -> f32 { return u; }",
                "@group",
            ),
            (
                "const nr_x = 1.0; fn sdf(p: vec3f) -> f32 { return nr_x; }",
                "nr_x",
            ),
            (
                "fn nr_sdf() {} fn sdf(p: vec3f) -> f32 { return 0.0; }",
                "nr_sdf",
            ),
            (
                "var<private> nr_x: f32; fn sdf(p: vec3f) -> f32 { return 0.0; }",
                "nr_x",
            ),
        ] {
            let error = parse(&format!(
                r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}}}}"#,
                serde_json::to_string(wgsl).unwrap()
            ))
            .expect_err(wgsl);
            assert!(error.contains(expected), "{error}");
        }
        // Reading NanoRaster's names is how a source reaches its images.
        assert!(parse(&format!(
            r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}}}}"#,
            serde_json::to_string(
                "fn sdf(p: vec3f) -> f32 { return textureSampleLevel(nr_image_3d_0, nr_image_sampler_0, p, 0.0).r; }"
            )
            .unwrap()
        ))
        .is_ok());
    }

    #[test]
    fn the_source_material_wins_over_the_option() {
        let wgsl = "fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; } struct M { color: vec3f, roughness: f32, metallic: f32 } fn material(p: vec3f) -> M { return M(vec3f(1.0), 0.5, 0.0); }";
        let scene = parse(&format!(
            r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}},"material":{{"color":[0,1,0]}}}}"#,
            serde_json::to_string(wgsl).unwrap()
        ))
        .expect("valid");
        assert!(scene.implicit.expect("implicit").source_material);
    }

    #[test]
    fn options_out_of_range_are_refused() {
        for (extra, expected) in [
            (r#","maxSteps":0"#, "maxSteps"),
            (r#","maxSteps":1025"#, "maxSteps"),
            (r#","stepScale":0"#, "stepScale"),
            (r#","hitDistance":-1"#, "hitDistance"),
            (
                r#","transform":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1]"#,
                "transform",
            ),
            (r#","parameters":{"nr_a":1}"#, "parameters"),
            (r#","parameters":{"1a":1}"#, "parameters"),
            (r#","material":{"roughness":2}"#, "material"),
            (r#","sources":[]"#, "unknown field"),
            (r#","march":{"bisections":25}"#, "march.bisections"),
            (r#","march":{"bisections":-1}"#, "invalid value"),
            (r#","march":{"relaxation":2}"#, "march.relaxation"),
            (r#","march":{"relaxation":0.5}"#, "march.relaxation"),
            (r#","march":{"normalOffset":0}"#, "march.normalOffset"),
            (r#","march":{"unresolved":"miss"}"#, "unknown variant"),
            (r#","march":{"gradient":true}"#, "fn gradient"),
            (r#","march":{"steps":1}"#, "unknown field"),
        ] {
            let error = parse(&format!("{{{SPHERE}{extra}}}")).expect_err(extra);
            assert!(error.contains(expected), "{extra}: {error}");
        }
        let error = parse(r#"{"wgsl":"fn s() {}","bounds":{"min":[0,0,0],"max":[1,1,1]}}"#)
            .expect_err("no sdf");
        assert!(error.contains("fn sdf"));
        let error = parse(r#"{"wgsl":"fn sdf(p: vec3f) -> f32 { return 0.0; }","bounds":{"min":[1,0,0],"max":[1,1,1]}}"#)
            .expect_err("flat bounds");
        assert!(error.contains("bounds"));
    }

    #[test]
    fn the_march_options_reach_the_uniform_block() {
        let uniform = |extra: &str| {
            parse(&format!("{{{SPHERE}{extra}}}"))
                .expect("valid")
                .implicit
                .expect("implicit")
                .uniform
        };
        // Defaults: 12 bisections, no relaxation, unresolved rays are
        // background, the taps twice the hit distance out.
        let defaults = uniform("");
        assert_eq!(defaults[45], 2.0 * 3f32.sqrt() * 1e-4);
        assert_eq!(defaults[46], 2.0 * defaults[45]);
        assert_eq!(defaults[47].to_bits(), DEFAULT_BISECTIONS);
        assert_eq!(defaults[48], 1.0);
        assert_eq!(defaults[49].to_bits(), 0);
        let set = uniform(
            r#","hitDistance":0.01,"march":{"bisections":0,"unresolved":"surface","relaxation":1.5,"normalOffset":0.05}"#,
        );
        assert_eq!(set[45], 0.01);
        assert_eq!(set[46], 0.05);
        assert_eq!(set[47].to_bits(), 0);
        assert_eq!(set[48], 1.5);
        assert_eq!(set[49].to_bits(), 1);
        assert_eq!(
            uniform(r#","march":{"bisections":24,"unresolved":"background"}"#)[47].to_bits(),
            MAX_BISECTIONS
        );
    }

    #[test]
    fn a_source_gradient_is_its_own_module() {
        let wgsl = "fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; } fn gradient(p: vec3f) -> vec4f { return vec4f(p, 1.0); }";
        let surface = |march: &str| {
            parse(&format!(
                r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}}{march}}}"#,
                serde_json::to_string(wgsl).unwrap()
            ))
            .expect("valid")
            .implicit
            .expect("implicit")
        };
        // A source may define `gradient` and not use it for normals.
        let taps = surface("");
        let source = surface(r#","march":{"gradient":true}"#);
        assert!(!taps.source_gradient && source.source_gradient);
        assert_ne!(taps.pipeline_key, source.pipeline_key);
        assert!(module_source(&taps).contains(include_str!("implicit_gradient_taps.wgsl")));
        assert!(module_source(&source).contains(include_str!("implicit_gradient_source.wgsl")));
        assert_eq!(
            surface(r#","march":{"gradient":false}"#).pipeline_key,
            taps.pipeline_key
        );
    }

    fn with_images(images: &str, texels: &[u8]) -> Result<glb::Scene, String> {
        let mut bytes = source(&format!("{{{SPHERE},\"images\":{images}}}"));
        bytes.push(0);
        bytes.extend_from_slice(texels);
        ImplicitSurface::parse_scene(&bytes)
    }

    #[test]
    fn images_take_their_texels_in_order() {
        let scene = with_images(
            r#"[{"dimension":"2d","format":"rgba8unorm","size":[2,1],"filter":"nearest","address":"repeat"},
                {"dimension":"3d","format":"r16float","size":[1,1,2]}]"#,
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
        )
        .expect("valid");
        let surface = scene.implicit.expect("implicit");
        assert_eq!(surface.images.len(), 2);
        assert_eq!(surface.images[0].texels, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(surface.images[0].filter, ImageFilter::Nearest);
        assert_eq!(surface.images[0].address, ImageAddress::Repeat);
        assert_eq!(surface.images[1].size, [1, 1, 2]);
        assert_eq!(surface.images[1].texels, [9, 10, 11, 12]);
        assert_eq!(surface.images[1].filter, ImageFilter::Linear);
        assert_eq!(surface.images[1].address, ImageAddress::Clamp);
    }

    #[test]
    fn images_out_of_range_are_refused() {
        let one = r#"{"dimension":"2d","format":"r8unorm","size":[1,1]}"#;
        for (images, texels, expected) in [
            (
                format!("[{one},{one},{one},{one},{one}]"),
                vec![0; 5],
                "at most 4",
            ),
            (
                r#"[{"dimension":"2d","format":"r8unorm","size":[1,1,1]}]"#.into(),
                vec![0],
                "size",
            ),
            (
                r#"[{"dimension":"3d","format":"r8unorm","size":[257,1,1]}]"#.into(),
                vec![0; 257],
                "size",
            ),
            (
                r#"[{"dimension":"2d","format":"r8unorm","size":[0,1]}]"#.into(),
                vec![],
                "size",
            ),
            (format!("[{one}]"), vec![], "texels must hold 1 bytes"),
            (format!("[{one}]"), vec![0, 0], "left over"),
            (
                r#"[{"dimension":"2d","format":"rgba32float","size":[1,1]}]"#.into(),
                vec![0; 16],
                "unknown variant",
            ),
        ] {
            let error = with_images(&images, &texels).expect_err(&images);
            assert!(error.contains(expected), "{images}: {error}");
        }
    }

    #[test]
    fn the_module_is_the_static_parts_around_the_source() {
        let scene = parse(&format!("{{{SPHERE}}}")).expect("valid");
        let text = module_source(&scene.implicit.expect("implicit"));
        assert!(text.contains("fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }"));
        assert!(text.starts_with("fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }\n"));
        assert!(text.contains(include_str!("lighting.wgsl")));
    }

    #[test]
    fn every_format_has_its_texel_size() {
        let sizes = [
            (ImageFormat::R8Unorm, 1),
            (ImageFormat::R16Float, 2),
            (ImageFormat::Rgba8Unorm, 4),
            (ImageFormat::Rgba8UnormSrgb, 4),
            (ImageFormat::Rgba16Float, 8),
        ];
        for (format, bytes) in sizes {
            assert_eq!(format.bytes_per_texel(), bytes);
            assert_eq!(
                format.wgpu().block_copy_size(None),
                Some(bytes as u32),
                "{format:?}"
            );
        }
    }

    #[test]
    fn sources_and_texels_over_their_ceilings_are_refused() {
        let long = format!(
            "{{\"wgsl\":\"fn sdf(p: vec3f) -> f32 {{ return 0.0; }}{}\",\"bounds\":{{\"min\":[0,0,0],\"max\":[1,1,1]}}}}",
            " ".repeat(MAX_SOURCE_BYTES)
        );
        assert!(parse(&long).expect_err("long").contains("limit"));
        let error = with_images(
            r#"[{"dimension":"3d","format":"rgba16float","size":[256,256,256]}]"#,
            &[],
        )
        .expect_err("too many texels");
        assert!(error.contains("more than"), "{error}");
    }

    #[test]
    fn a_transform_must_keep_the_bounds_finite() {
        let error = parse(
            r#"{"wgsl":"fn sdf(p: vec3f) -> f32 { return 0.0; }","bounds":{"min":[-2,-2,-2],"max":[2,2,2]},"transform":[2e38,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]}"#,
        )
        .expect_err("overflows");
        assert!(error.contains("finite"), "{error}");
    }

    #[test]
    fn a_reflection_reverses_the_box_winding() {
        let indices = |transform: &str| {
            parse(&format!(r#"{{{SPHERE},"transform":{transform}}}"#))
                .expect("valid")
                .meshes[0]
                .primitives[0]
                .indices
                .clone()
        };
        let plain = indices("[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]");
        let mirrored = indices("[-1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]");
        for (plain, mirrored) in plain.chunks(3).zip(mirrored.chunks(3)) {
            assert_eq!([plain[0], plain[2], plain[1]], mirrored);
        }
    }

    #[test]
    fn a_parameter_reaches_an_override_by_its_id() {
        let scene = parse(&format!(
            r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}},"parameters":{{"radius":0.5,"scale":2}}}}"#,
            serde_json::to_string(
                "@id(12) override radius: f32;\n@id(0x3u) override scale: f32;\nfn sdf(p: vec3f) -> f32 { return length(p) * scale - radius; }"
            )
            .unwrap()
        ))
        .expect("valid");
        assert_eq!(
            scene.implicit.expect("implicit").parameters,
            [("12".to_string(), 0.5), ("3".to_string(), 2.0)]
        );
    }

    #[test]
    fn parameters_key_the_pipelines() {
        let key = |value: &str| {
            parse(&format!(
                r#"{{{SPHERE},"parameters":{{"radius":{value}}}}}"#
            ))
            .expect("valid")
            .implicit
            .expect("implicit")
            .pipeline_key
        };
        assert_eq!(key("0.5"), key("0.5"));
        assert_ne!(key("0.5"), key("0.6"));
    }

    /// One frame of `source` (an implicit-surface JSON body, then texels) on
    /// this host's adapter, as straight RGBA8.
    fn render(
        renderer: &mut crate::Renderer,
        source: &[u8],
        options: &str,
    ) -> Result<Vec<u8>, crate::RenderError> {
        pollster::block_on(renderer.render_image_request(source, options))
    }

    const FRAME: &str = r#"{"format":"raw","width":64,"height":64,"camera":{"framing":"fixed","position":[0,0,3],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"orthographic","verticalSpan":2}}}"#;
    const CUT: &str = r#"{"format":"raw","width":64,"height":64,"camera":{"framing":"fixed","position":[0,0,3],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"orthographic","verticalSpan":2}},"sections":{"planes":[{"point":[0,0,0],"normal":[0,0,-1]}]}}"#;

    fn surface(wgsl: &str, extra: &str) -> Vec<u8> {
        source(&format!(
            r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}}{extra}}}"#,
            serde_json::to_string(wgsl).unwrap()
        ))
    }

    fn pixel(image: &[u8], x: usize, y: usize) -> [u8; 4] {
        let offset = (y * 64 + x) * 4;
        image[offset..offset + 4].try_into().unwrap()
    }

    const PAINTED: &str = "fn sdf(p: vec3f) -> f32 { return length(p) - 0.6; }
struct Paint { color: vec3f, roughness: f32, metallic: f32 }
fn material(p: vec3f) -> Paint {
  return Paint(select(vec3f(0.9, 0.05, 0.05), vec3f(0.05, 0.05, 0.9), p.x > 0.0), 0.6, 0.0);
}";

    #[test]
    fn a_surface_draws_its_material_and_its_cap() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let whole = render(&mut renderer, &surface(PAINTED, ""), FRAME).expect("whole");
        let [r, _, b, a] = pixel(&whole, 22, 32);
        assert!(a == 255 && r > b, "left is red");
        let [r, _, b, _] = pixel(&whole, 42, 32);
        assert!(b > r, "right is blue");
        assert_eq!(pixel(&whole, 1, 1)[3], 0);
        // The same source again reuses its pipelines and repeats exactly.
        assert_eq!(
            render(&mut renderer, &surface(PAINTED, ""), FRAME).expect("again"),
            whole
        );

        let cut = render(&mut renderer, &surface(PAINTED, ""), CUT).expect("cut");
        assert_ne!(cut, whole);
        // The cap pipeline is compiled once.
        assert_eq!(
            render(&mut renderer, &surface(PAINTED, ""), CUT).expect("cut again"),
            cut
        );
        let [r, _, b, a] = pixel(&cut, 22, 32);
        assert!(a == 255 && r > b, "the cap keeps the red half");
        let [r, _, b, _] = pixel(&cut, 42, 32);
        assert!(b > r, "and the blue half");

        let constant = render(
            &mut renderer,
            &surface(
                "fn sdf(p: vec3f) -> f32 { return length(p) - 0.6; }",
                r#","material":{"color":[0.05,0.9,0.05]}"#,
            ),
            FRAME,
        )
        .expect("constant");
        let [r, g, _, _] = pixel(&constant, 22, 32);
        assert!(g > r, "the option shades a source without a material");
    }

    /// A perspective view down -Z from `[0, 0, z]`, with `clipping` if given.
    fn looking_down_z(z: f32, clipping: &str) -> String {
        format!(
            r#"{{"format":"raw","width":64,"height":64,"camera":{{"framing":"fixed","position":[0,0,{z}],"target":[0,0,-10],"up":[0,1,0],"projection":{{"kind":"perspective","verticalFieldOfView":40}}{clipping}}}}}"#
        )
    }

    #[test]
    fn a_reflected_or_id_keyed_surface_still_draws() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let mirrored = render(
            &mut renderer,
            &surface(
                PAINTED,
                r#","transform":[-1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]"#,
            ),
            FRAME,
        )
        .expect("mirrored");
        let [r, _, b, a] = pixel(&mirrored, 42, 32);
        assert!(a == 255 && r > b, "the mirror puts red on the right");
        let keyed = render(
            &mut renderer,
            &surface(
                "@id(7) override radius: f32 = 0.1;\nfn sdf(p: vec3f) -> f32 { return length(p) - radius; }",
                r#","parameters":{"radius":0.6}"#,
            ),
            FRAME,
        )
        .expect("an @id override takes its parameter by name");
        assert_eq!(pixel(&keyed, 48, 32)[3], 255);
    }

    #[test]
    fn the_camera_planes_clip_the_hit_not_the_box() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let sphere = |radius: f32, side: f32| {
            source(&format!(
                r#"{{"wgsl":"fn sdf(p: vec3f) -> f32 {{ return length(p) - {radius}; }}","bounds":{{"min":[-{side},-{side},-{side}],"max":[{side},{side},{side}]}}}}"#
            ))
        };
        // The box's exit lies past the far plane, the sphere in front of it.
        let far = render(
            &mut renderer,
            &sphere(0.5, 1.0),
            &looking_down_z(3.0, r#","clipping":{"near":0.5,"far":3.75}"#).replace(",-10]", ",0]"),
        )
        .expect("far");
        assert_eq!(pixel(&far, 32, 32)[3], 255, "the sphere is inside far");
        // The sphere's front lies before the near plane: clipped, not drawn
        // at the near plane.
        let near = render(
            &mut renderer,
            &sphere(1.0, 2.0),
            &looking_down_z(5.0, r#","clipping":{"near":4.5,"far":10}"#).replace(",-10]", ",0]"),
        )
        .expect("near");
        assert_eq!(pixel(&near, 32, 32)[3], 0, "the sphere is before near");
    }

    #[test]
    fn a_camera_inside_the_solid_sees_where_it_leaves() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let wgsl = "fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }
struct Paint { color: vec3f, roughness: f32, metallic: f32 }
fn material(p: vec3f) -> Paint {
  return Paint(select(vec3f(0.05, 0.05, 0.9), vec3f(0.9, 0.05, 0.05), p.z < -0.4), 0.6, 0.0);
}";
        let inside = render(
            &mut renderer,
            &surface(wgsl, ""),
            &looking_down_z(0.2, r#","clipping":{"near":0.01,"far":10}"#),
        )
        .expect("inside");
        let [r, _, b, a] = pixel(&inside, 32, 32);
        assert!(a == 255 && r > b, "the far wall, not the eye: {r} {b} {a}");
    }

    #[test]
    fn the_ground_shadow_is_the_surfaces_not_its_boxs() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        // A small ball standing on the floor in a box 16 times as wide.
        let ball = source(&format!(
            r#"{{"wgsl":{},"bounds":{{"min":[-2,0,-2],"max":[2,4,2]}}}}"#,
            serde_json::to_string(
                "fn sdf(p: vec3f) -> f32 { return length(p - vec3f(0.0, 0.25, 0.0)) - 0.25; }"
            )
            .unwrap()
        ));
        // From above, 6 units across 64 pixels, on white.
        let mut from_above = |ground: &str| {
            render(
                &mut renderer,
                &ball,
                &format!(
                    r#"{{"format":"raw","width":64,"height":64,"background":[1,1,1,1],"ground":{ground},"camera":{{"framing":"fixed","position":[0,10,0],"target":[0,0,0],"up":[0,0,-1],"projection":{{"kind":"orthographic","verticalSpan":6}}}}}}"#
                ),
            )
            .expect("ground")
        };
        let bare = from_above("false");
        let grounded = from_above("true");
        let (mut shadowed, mut farthest) = (0, 0.0f32);
        for (index, (bare, grounded)) in bare.chunks(4).zip(grounded.chunks(4)).enumerate() {
            if bare[3] == 255
                && bare[..3] == [255, 255, 255]
                && u16::from(grounded[1]) + 8 < u16::from(bare[1])
            {
                shadowed += 1;
                let (x, y) = (
                    (index % 64) as f32 + 0.5 - 32.0,
                    (index / 64) as f32 + 0.5 - 32.0,
                );
                farthest = farthest.max(x.hypot(y) * 6.0 / 64.0);
            }
        }
        // The ball's shadow lies round it; the box's would reach 2 units and
        // more, to its corners.
        assert!(shadowed > 20, "{shadowed} pixels in shadow");
        assert!(
            farthest < 1.2,
            "shadow reaches {farthest} units from the ball"
        );
    }

    #[test]
    fn ground_occlusion_darkens_the_surface_near_its_floor() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let sphere = surface("fn sdf(p: vec3f) -> f32 { return length(p) - 0.9; }", "");
        let mut lit = |ground: &str| {
            render(
                &mut renderer,
                &sphere,
                &FRAME.replace(
                    r#""format":"raw","#,
                    &format!(r#""format":"raw","ground":{ground},"#),
                ),
            )
            .expect("ground")
        };
        let plain = lit(r#"{"occlusion":false}"#);
        let occluded = lit("true");
        let (mut darker, mut brighter) = (0, 0);
        for (plain, occluded) in plain.chunks(4).zip(occluded.chunks(4)) {
            if plain[3] == 255 {
                darker += usize::from(occluded[1] + 1 < plain[1]);
                brighter += usize::from(occluded[1] > plain[1]);
            }
        }
        // Brighter only where the outline's antialiasing shifts.
        assert!(
            darker > 50 && brighter * 20 < darker,
            "{darker} surface pixels darken near the floor, {brighter} brighten"
        );
    }

    #[test]
    fn render_rgba_prepares_the_surface() {
        let (options, _) = crate::RenderRequest::from_json(FRAME)
            .and_then(|request| request.resolve())
            .expect("options");
        let rendered = pollster::block_on(crate::render_rgba(&surface(PAINTED, ""), &options))
            .expect("pixels");
        assert_eq!(pixel(&rendered.rgba, 32, 32)[3], 255);
        // With a ground, the single-view path traces the same shadow as a plan.
        let grounded = FRAME.replace(r#""format":"raw","#, r#""format":"raw","ground":true,"#);
        let (options, _) = crate::RenderRequest::from_json(&grounded)
            .and_then(|request| request.resolve())
            .expect("options");
        let rendered = pollster::block_on(crate::render_rgba(&surface(PAINTED, ""), &options))
            .expect("pixels");
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let planned = render(&mut renderer, &surface(PAINTED, ""), &grounded).expect("plan");
        assert_eq!(rendered.rgba, planned);
    }

    #[test]
    fn images_of_every_format_reach_the_source() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let wgsl = "fn sdf(p: vec3f) -> f32 {
  let a = textureLoad(nr_image_2d_0, vec2i(0), 0).g + textureLoad(nr_image_3d_1, vec3i(0), 0).r;
  let b = textureSampleLevel(nr_image_2d_2, nr_image_sampler_2, vec2f(0.5), 0.0).r;
  let c = textureSampleLevel(nr_image_3d_3, nr_image_sampler_3, vec3f(0.5), 0.0).r;
  return length(p) - 0.2 * (a + b + c);
}";
        let images = r#","images":[
            {"dimension":"2d","format":"rgba8unorm","size":[1,1]},
            {"dimension":"3d","format":"r8unorm","size":[1,1,1],"filter":"nearest","address":"repeat"},
            {"dimension":"2d","format":"r16float","size":[1,1],"address":"mirror"},
            {"dimension":"3d","format":"rgba16float","size":[1,1,1]}]"#;
        let mut bytes = surface(wgsl, images);
        bytes.push(0);
        // 1.0 in each: rgba8 (g = 255), r8 255, r16float 1.0, rgba16float r = 1.0.
        bytes.extend_from_slice(&[
            0, 255, 0, 255, 255, 0x00, 0x3c, 0x00, 0x3c, 0, 0, 0, 0, 0, 0,
        ]);
        let image = render(&mut renderer, &bytes, FRAME).expect("images");
        // Radius 0.8: the surface reaches past x = 0.6.
        assert_eq!(pixel(&image, 52, 32)[3], 255);
        let mut srgb = surface(
            "fn sdf(p: vec3f) -> f32 { return length(p) - 0.8 * textureLoad(nr_image_2d_0, vec2i(0), 0).r; }",
            r#","images":[{"dimension":"2d","format":"rgba8unorm-srgb","size":[1,1]}]"#,
        );
        srgb.push(0);
        srgb.extend_from_slice(&[255, 0, 0, 255]);
        let image = render(&mut renderer, &srgb, FRAME).expect("srgb");
        assert_eq!(pixel(&image, 52, 32)[3], 255);
    }

    #[test]
    fn a_bad_source_is_a_shader_failure_before_any_frame() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let error = render(
            &mut renderer,
            &surface("fn sdf(p: vec3f) -> f32 { return missing; }", ""),
            FRAME,
        )
        .expect_err("does not compile");
        assert!(matches!(error, crate::RenderError::Shader(_)), "{error}");
        assert!(
            error.to_string().starts_with("shader: implicit.wgsl: "),
            "{error}"
        );
        let error = render(
            &mut renderer,
            &surface(PAINTED, r#","parameters":{"radius":1}"#),
            FRAME,
        )
        .expect_err("names no override");
        assert!(matches!(error, crate::RenderError::Shader(_)), "{error}");
        // The renderer is unharmed, and nine value sets evict the oldest.
        let radius =
            "override radius: f32 = 0.5;\nfn sdf(p: vec3f) -> f32 { return length(p) - radius; }";
        for step in 0..9 {
            let parameters = format!(r#","parameters":{{"radius":0.{}}}"#, step + 1);
            render(&mut renderer, &surface(radius, &parameters), FRAME).expect("value set");
        }
    }

    /// The thin-shell fixture every host draws: a distance that overestimates
    /// leaves a wall a plain march steps into; red marks a hit inside it.
    const THIN_SHELL: &str = include_str!("../../../tests/fixtures/thin-shell.wgsl");

    #[test]
    fn a_step_past_a_thin_wall_is_bisected_onto_it() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        // Into the scoop, as the shell's thin side faces the camera.
        let view = r#"{"format":"raw","width":64,"height":64,"lines":false,"camera":{"framing":"fixed","position":[0,-80,8],"target":[0,0,0],"up":[0,0,1],"projection":{"kind":"perspective","verticalFieldOfView":26}}}"#;
        let shell = |march: &str| {
            source(&format!(
                r#"{{"wgsl":{},"bounds":{{"min":[-6,-4,-16],"max":[6,4,17]}}{march}}}"#,
                serde_json::to_string(THIN_SHELL).unwrap()
            ))
        };
        let inside = |image: &[u8]| {
            image
                .chunks(4)
                .filter(|p| p[3] == 255 && p[0] > p[1].saturating_add(16))
                .count()
        };
        for ao in ["", r#""ao":{"intensity":0},"#] {
            let options = view.replace(r#""lines""#, &format!(r#"{ao}"lines""#));
            let landed = render(
                &mut renderer,
                &shell(r#","march":{"bisections":0}"#),
                &options,
            )
            .expect("landed");
            let bisected = render(&mut renderer, &shell(""), &options).expect("bisected");
            let wrong = inside(&landed);
            assert!(wrong > 50, "{wrong} hits inside the wall");
            assert_eq!(inside(&bisected), 0);
        }
    }

    #[test]
    fn a_step_does_not_clear_a_thin_wall_on_an_overstated_distance() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        // Into the scoop's long axis, where the scoop returns up to six times
        // its distance. The box leaves room in front, so rays enter it outside
        // the scoop and see the overstated distance on their way in.
        let view = r#"{"format":"raw","width":128,"height":128,"lines":false,"camera":{"framing":"fixed","position":[0,-80,1.5],"target":[0,0,1.5],"up":[0,0,1],"projection":{"kind":"perspective","verticalFieldOfView":24}}}"#;
        let mut covered = |march: &str| {
            let shell = source(&format!(
                r#"{{"wgsl":{},"bounds":{{"min":[-6,-12,-16],"max":[6,4,17]}}{march}}}"#,
                serde_json::to_string(THIN_SHELL).unwrap()
            ));
            let image = render(&mut renderer, &shell, view).expect("shell");
            image.chunks(4).map(|p| p[3] > 0).collect::<Vec<_>>()
        };
        // A tenth of each step clears no wall.
        let reference = covered(r#","stepScale":0.1,"maxSteps":1024"#);
        assert!(reference.iter().filter(|hit| **hit).count() > 2000);
        for march in ["", r#","march":{"relaxation":1.4}"#] {
            let drawn = covered(march);
            let holes = reference
                .iter()
                .zip(&drawn)
                .filter(|(reference, drawn)| **reference && !**drawn)
                .count();
            assert_eq!(holes, 0, "{march}");
        }
    }

    #[test]
    fn a_cautious_distance_that_loosens_keeps_its_steps() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        // Never more than the true distance, yet eightfold larger one sample
        // into the box: 194 of the default 256 samples reach the sphere.
        let cautious = "fn sdf(p: vec3f) -> f32 {
  let weight = clamp((p.z - 0.999755859375) * 4096.0, 0.0, 1.0);
  return min(length(p) - 0.25, mix(0.00390625, 0.00048828125, weight));
}";
        let view = r#"{"format":"raw","width":65,"height":65,"lines":false,"camera":{"framing":"fixed","position":[0,0,3],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"perspective","verticalFieldOfView":30}}}"#;
        let shape = source(&format!(
            r#"{{"wgsl":{},"bounds":{{"min":[-1,-1,-1],"max":[1,1,1]}}}}"#,
            serde_json::to_string(cautious).unwrap()
        ));
        let image = render(&mut renderer, &shape, view).expect("cautious");
        assert_eq!(image[(32 * 65 + 32) * 4 + 3], 255);
    }

    #[test]
    fn unresolved_rays_and_source_gradients_follow_the_march() {
        let mut renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("adapter");
        let sphere = "fn sdf(p: vec3f) -> f32 { return length(p) - 0.6; }";
        let covered = |image: &[u8]| image.chunks(4).filter(|p| p[3] == 255).count();
        // One step reaches no surface: background, or the search's crossing.
        let starved = |unresolved: &str| {
            surface(
                sphere,
                &format!(r#","maxSteps":1,"march":{{"unresolved":"{unresolved}"}}"#),
            )
        };
        let background = render(&mut renderer, &starved("background"), FRAME).expect("background");
        let searched = render(&mut renderer, &starved("surface"), FRAME).expect("surface");
        assert_eq!(covered(&background), 0);
        assert_eq!(pixel(&searched, 32, 32)[3], 255);
        // A ray past the sphere finds no crossing: drawn at its closest approach.
        assert_eq!(pixel(&searched, 1, 1)[3], 255);
        // Relaxation and a near normal offset keep an exact sphere's picture.
        let plain = render(&mut renderer, &surface(sphere, ""), FRAME).expect("plain");
        let relaxed = render(
            &mut renderer,
            &surface(
                sphere,
                r#","march":{"relaxation":1.9,"normalOffset":0.002}"#,
            ),
            FRAME,
        )
        .expect("relaxed");
        assert_eq!(covered(&relaxed), covered(&plain));
        assert_eq!(pixel(&relaxed, 32, 32), pixel(&plain, 32, 32));
        // A valid gradient of +Z flattens the shading; an invalid one is the taps'.
        let gradient = |w: &str| {
            surface(
                &format!(
                    "{sphere}\nfn gradient(p: vec3f) -> vec4f {{ return vec4f(0.0, 0.0, 1.0, {w}); }}"
                ),
                r#","march":{"gradient":true}"#,
            )
        };
        let unoccluded = FRAME.replace(
            r#""format":"raw","#,
            r#""format":"raw","ao":{"intensity":0},"#,
        );
        let flat = render(&mut renderer, &gradient("1.0"), &unoccluded).expect("flat");
        assert_eq!(pixel(&flat, 20, 32), pixel(&flat, 32, 32));
        let round = render(&mut renderer, &surface(sphere, ""), &unoccluded).expect("round");
        assert_ne!(pixel(&round, 20, 32), pixel(&round, 32, 32));
        let invalid = render(&mut renderer, &gradient("0.0"), FRAME).expect("invalid");
        assert_eq!(invalid, plain);
    }
}
