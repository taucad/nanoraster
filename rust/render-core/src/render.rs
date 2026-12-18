//! Surface-less wgpu render path: adapter with `compatible_surface: None`,
//! single-sample HDR passes with the viewer's FXAA into an sRGB output
//! texture, `copy_texture_to_buffer` readback
//! with 256-byte row alignment. No canvas anywhere — the same code runs on
//! native backends and browser WebGPU.
//!
//! State crosses the boundary as handles; work crosses as plans. [`Renderer`]
//! owns everything whose lifetime is "the process/worker" (device, queue,
//! shader, layouts, pipeline and target caches); [`Scene`] owns one GLB's
//! parsed geometry plus its GPU buffers; [`Renderer::execute_plan`] is the one
//! render loop every public entry point funnels through.

use crate::encode::{ImageFormat, encode_owned};
use crate::glb::{self, MODE_TRIANGLES, Material};
use crate::{
    CameraProjection, MAX_SECTION_PLANES, Projection, RenderCamera, RenderError, RenderOptions,
    with_view_result,
};
use glam::{Mat4, Vec3};
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wgpu::util::DeviceExt;

// Native backends treat this as a hint; browser descriptors are validated once
// per initialized device before any production targets use the optional flag.
const TRANSIENT_ATTACHMENT_USAGE: wgpu::TextureUsages =
    wgpu::TextureUsages::RENDER_ATTACHMENT.union(wgpu::TextureUsages::TRANSIENT_ATTACHMENT);

async fn pass_local_attachment_usage(device: &wgpu::Device) -> wgpu::TextureUsages {
    #[cfg(target_arch = "wasm32")]
    {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("transient capability probe"),
                    size: wgpu::Extent3d {
                        width: 4,
                        height: 4,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DEPTH_FORMAT,
                    usage: TRANSIENT_ATTACHMENT_USAGE,
                    view_formats: &[],
                })
                .destroy();
        }
        if scope.pop().await.is_some() {
            return wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = device;
    TRANSIENT_ATTACHMENT_USAGE
}
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Depth-bias slope scale bakes the stroke width into each mesh pipeline, so
/// the cache keys on `line_width_px` bits; mixed-height plans stay small and
/// this bound keeps a long-lived renderer from accumulating one pair per size
/// it has ever seen.
const MAX_CACHED_PIPELINE_PAIRS: usize = 16;
/// Retention budget for [`Renderer::trim_targets`], in pixels (2048²). Above
/// it a target set is worth tens of megabytes, which the one-shot façade's
/// process-lifetime renderer must not pin after the render that needed it.
const MAX_RETAINED_TARGET_PIXELS: u64 = 2048 * 2048;

pub struct Rendered {
    /// Straight-alpha, sRGB-encoded RGBA8 rows, tightly packed.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct CameraState {
    pub(crate) projection: Mat4,
    pub(crate) view: Mat4,
    pub(crate) forward: Vec3,
    pub(crate) target_depth: f32,
}

struct GpuMesh {
    source_primitive_index: usize,
    positions: wgpu::Buffer,
    normals: wgpu::Buffer,
    surface_attributes: wgpu::Buffer,
    transparent: bool,
    transmission: bool,
    constant_attributes: bool,
    alpha_blend: bool,
    /// Peak emissive channel times strength; zero for unlit materials.
    emission_peak: f32,
    center: Vec3,
    indices: wgpu::Buffer,
    index_count: u32,
    bind_group: wgpu::BindGroup,
    /// The bounding box of an implicit surface: `bind_group` then holds the
    /// surface's uniform block and the box draws with the implicit pipelines.
    implicit: bool,
}

struct GpuLines {
    source_primitive_index: usize,
    segments: wgpu::Buffer,
    segment_count: u32,
    bind_group: wgpu::BindGroup,
}

struct GpuMeshAsset {
    source_mesh_index: usize,
    surfaces: Vec<GpuMesh>,
    lines: Vec<GpuLines>,
}

struct GpuInstance {
    model: Mat4,
    source_node_index: usize,
    mesh_index: usize,
    bind_group: wgpu::BindGroup,
}

/// One GLB's geometry uploaded to one renderer's device.
pub(crate) struct SceneBuffers {
    gpu_assets: Vec<GpuMeshAsset>,
    gpu_instances: Vec<GpuInstance>,
    texture_pixels: wgpu::Buffer,
    features: ShaderFeatures,
    /// Light-source primitive instances, for derived lights.
    emitters: Vec<crate::emitter_lights::EmitterPatch>,
    /// The implicit surface this scene is, when it is one.
    implicit: Option<std::sync::Arc<crate::implicit::ImplicitSurface>>,
}

#[derive(Clone, Copy, Default)]
struct ShaderFeatures {
    texture_mask: u32,
    clearcoat: bool,
    anisotropy_sheen: bool,
    /// The view's ground darkens surfaces near its floor.
    ground_occlusion: bool,
    /// Some primitive transmits light (`KHR_materials_transmission`).
    transmission: bool,
    /// Some primitive has a thin film (`KHR_materials_iridescence`).
    iridescence: bool,
}

/// Scene handle: parsed CPU geometry plus its GPU buffers. The parsed half is
/// retained so device loss can transparently re-upload — the buffers carry the
/// device generation they were uploaded under and go stale when the renderer
/// recreates its device. Internal seam by design; exposure is trigger-gated.
pub(crate) struct Scene {
    pub(crate) parsed: glb::Scene,
    buffers: Option<(u64, SceneBuffers)>,
}

impl Scene {
    pub(crate) fn new(parsed: glb::Scene) -> Self {
        Self {
            parsed,
            buffers: None,
        }
    }
}

struct PipelinePair {
    surfaces: SurfacePipelines,
    screen: wgpu::RenderPipeline,
    mip: wgpu::RenderPipeline,
    cap: wgpu::RenderPipeline,
    /// Clears the light-source target under section caps before the bloom.
    cap_mask: Option<wgpu::RenderPipeline>,
    line: wgpu::RenderPipeline,
    /// `line` for the surface pass, beside the light-source target when it is drawn.
    surface_line: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    output: wgpu::RenderPipeline,
}

/// Which light-source passes a view draws. All stay off unless a visible
/// light source draws.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct EmissionPasses {
    /// The emission target, which the AO lift and the bloom read.
    target: bool,
    /// AO keeps the emitted share of each pixel.
    lift: bool,
    /// The bloom chain and its composite.
    glow: bool,
}

impl EmissionPasses {
    fn new(source: bool, ao: bool, bloom: bool) -> Self {
        Self {
            target: source && (ao || bloom),
            lift: source && ao,
            glow: source && bloom,
        }
    }
}

struct AoPipelines {
    texture_mask: u32,
    depth_mesh: wgpu::RenderPipeline,
    depth_constant_mesh: wgpu::RenderPipeline,
    /// GTAO estimate at `resolutionScale`.
    estimate: wgpu::RenderPipeline,
    /// Edge-aware denoise at `resolutionScale`.
    denoise: wgpu::RenderPipeline,
    /// Guided upsample to the output resolution.
    upsample: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    frame_buffer: wgpu::Buffer,
}

struct AoTargets {
    /// Estimate and denoise extent: the output scaled by `resolutionScale`.
    extent: (u32, u32),
    depth_view: wgpu::TextureView,
    /// View-space shading normals, octahedral RG8, written beside `depth_view`.
    normal_view: wgpu::TextureView,
    test_depth_view: wgpu::TextureView,
    estimate_view: wgpu::TextureView,
    blur_view: wgpu::TextureView,
    full_view: wgpu::TextureView,
}

struct GpuCap {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

/// World-space fat-line segments drawn in one flat colour.
struct GpuStroke {
    segments: wgpu::Buffer,
    count: u32,
    material: wgpu::BindGroup,
}

pub(crate) struct PresentationBuffers {
    cap: Option<GpuCap>,
    /// Cap outlines, in black.
    boundary: Option<GpuStroke>,
    /// Open cut chains of uncertified sources, in the open-chain colour.
    open_chains: Option<GpuStroke>,
    identity_object: Option<wgpu::BindGroup>,
    /// Per plane and source section outcome, reported through timings.
    pub(crate) sections: Vec<crate::section::SectionSourceReport>,
    /// The ground of each visible set the plan draws.
    pub(crate) ground: crate::ground::GroundPlan,
}

/// Render targets for one output size. A second readback buffer is acquired
/// only when the executor overlaps two views of this target set.
#[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
#[path = "profile.rs"]
mod profile;

struct SizedTargets {
    width: u32,
    height: u32,
    extent: wgpu::Extent3d,
    /// The display-transformed surfaces, FXAA's input.
    display_view: wgpu::TextureView,
    opaque_view: wgpu::TextureView,
    opaque_levels: Vec<wgpu::TextureView>,
    opaque_mips: wgpu::TextureView,
    transmission: bool,
    ao: Option<AoTargets>,
    composite_view: Option<wgpu::TextureView>,
    /// Light-source emission, while a visible light source draws with AO or bloom.
    emission_view: Option<wgpu::TextureView>,
    /// The bloom chain, while a visible light source draws with bloom.
    bloom: Option<crate::bloom::BloomTargets>,
    depth_view: wgpu::TextureView,
    resolve_texture: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    readback: Vec<Arc<Readback>>,
    unpadded_bytes_per_row: u32,
    padded_bytes_per_row: u32,
}

// wgpu's WebGPU backend frees nothing on drop, so a retired target set would
// hold its GPU memory until the JS garbage collector runs: about 100 MB at
// 1276x798 with HDR, transmission mips and AO. Browsers with a fixed GPU
// budget then fail a later allocation, surfacing as a rejected `map_async` on
// a live device. Destroying is safe for work already submitted.
impl Drop for SizedTargets {
    fn drop(&mut self) {
        let mut views = vec![
            &self.display_view,
            &self.opaque_view,
            &self.opaque_mips,
            &self.depth_view,
            &self.resolve_view,
        ];
        if let Some(composite) = &self.composite_view {
            views.push(composite);
        }
        views.extend(&self.emission_view);
        if let Some(bloom) = &self.bloom {
            views.extend(bloom.views());
        }
        if let Some(ao) = &self.ao {
            views.extend([
                &ao.depth_view,
                &ao.test_depth_view,
                &ao.estimate_view,
                &ao.blur_view,
                &ao.full_view,
            ]);
        }
        for view in views {
            view.texture().destroy();
        }
    }
}

/// A readback buffer shared by its target set and any view still reading it
/// back, destroyed when the last of them lets go (see `SizedTargets`' drop).
struct Readback(wgpu::Buffer);

impl std::ops::Deref for Readback {
    type Target = wgpu::Buffer;

    fn deref(&self) -> &wgpu::Buffer {
        &self.0
    }
}

impl Readback {
    fn new(device: &wgpu::Device, size: u64) -> Self {
        Self(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }))
    }
}

fn validate_target_extent(
    width: u32,
    height: u32,
    limits: &wgpu::Limits,
) -> Result<(), RenderError> {
    if width > limits.max_texture_dimension_2d || height > limits.max_texture_dimension_2d {
        return Err(RenderError::Gpu(format!(
            "requested {width}x{height} exceeds device maxTextureDimension2D {}",
            limits.max_texture_dimension_2d
        )));
    }
    let readback = u64::from(width).div_ceil(64) * 256 * u64::from(height);
    if readback > limits.max_buffer_size {
        return Err(RenderError::Gpu(format!(
            "requested readback {readback} bytes exceeds device maxBufferSize {}",
            limits.max_buffer_size
        )));
    }
    Ok(())
}

/// The light-source emission target, HDR like the viewer's emissive MRT.
fn emission_target(device: &wgpu::Device, size: wgpu::Extent3d) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("light-source emission"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn composite_target(device: &wgpu::Device, size: wgpu::Extent3d) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("composite HDR"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            // Starts as a copy of the opaque image; transparent surfaces blend over it.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

impl SizedTargets {
    // A view retains its buffer until mapping and CPU consumption finish, even
    // after resize retires its target set. Never copy into an in-flight buffer.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn acquire_readback(&mut self, device: &wgpu::Device) -> usize {
        if let Some(index) = self
            .readback
            .iter()
            .position(|buffer| Arc::strong_count(buffer) == 1)
        {
            return index;
        }
        let index = self.readback.len();
        self.readback.push(Arc::new(Readback::new(
            device,
            u64::from(self.padded_bytes_per_row) * u64::from(self.height),
        )));
        index
    }
}

impl Drop for Readback {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

/// One submitted view awaiting readback. Owns clones of the wgpu handles it
/// needs so target-cache turnover cannot invalidate it.
struct InFlightView {
    #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
    probe: Option<profile::Probe>,
    buffer: Arc<Readback>,
    receiver: futures_channel::oneshot::Receiver<Result<(), wgpu::BufferAsyncError>>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    submission: wgpu::SubmissionIndex,
    height: u32,
    unpadded_bytes_per_row: u32,
    padded_bytes_per_row: u32,
    opaque_background: bool,
}

/// Cumulative resource-acquisition counters; timings reporting snapshots them
/// around a plan to attribute work to that call.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) device_requests: u32,
    pub(crate) pipeline_sets: u32,
    pub(crate) presentation_builds: u32,
    pub(crate) scene_uploads: u32,
    pub(crate) target_allocations: u32,
}

impl Counters {
    pub(crate) fn since(self, start: Self) -> Self {
        Self {
            device_requests: self.device_requests - start.device_requests,
            pipeline_sets: self.pipeline_sets - start.pipeline_sets,
            presentation_builds: self.presentation_builds - start.presentation_builds,
            scene_uploads: self.scene_uploads - start.scene_uploads,
            target_allocations: self.target_allocations - start.target_allocations,
        }
    }
}

/// Everything scoped to one `wgpu::Device`, rebuilt wholesale on device loss.
struct DeviceState {
    specialize_anisotropy_sheen: bool,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pass_local_usage: wgpu::TextureUsages,
    shader: wgpu::ShaderModule,
    /// `shader` with the light-source target, built for the first visible source.
    emission_shader: Option<wgpu::ShaderModule>,
    frame_buffer: wgpu::Buffer,
    /// The frame group for the current view's environment: `room_frame`, or
    /// the card environment's group.
    frame_bind_group: wgpu::BindGroup,
    frame_layout: wgpu::BindGroupLayout,
    dfg_map: wgpu::TextureView,
    lighting_sampler: wgpu::Sampler,
    room_frame: wgpu::BindGroup,
    /// Last prefiltered analytic environment, kept while it repeats.
    analytic_frame: Option<(crate::AnalyticEnvironment, wgpu::BindGroup)>,
    prim_layout: wgpu::BindGroupLayout,
    scene_layout: wgpu::BindGroupLayout,
    scene_sampler: wgpu::Sampler,
    empty_scene: wgpu::TextureView,
    empty_ao: wgpu::TextureView,
    default_material: wgpu::BindGroup,
    identity_object: wgpu::BindGroup,
    object_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    /// Keyed on `line_width_px` bits and whether wireframe bias is needed.
    pipelines: Vec<(u64, PipelinePair)>,
    ao_pipelines: Option<AoPipelines>,
    /// Implicit-surface pipelines by `ImplicitSurface::pipeline_key`, oldest first.
    implicit_pipelines: Vec<(u64, crate::implicit::ImplicitPipelines)>,
    /// The implicit surface's group layout and its pipeline layout.
    implicit_layout: wgpu::BindGroupLayout,
    implicit_pipeline_layout: wgpu::PipelineLayout,
    bloom_pipelines: Option<crate::bloom::BloomPipelines>,
    /// The gradient and ground output composite, built for the first of them.
    scene_output: Option<crate::scene_output::SceneOutput>,
    /// The ground bake's passes and textures, built for the first ground.
    ground_baker: Option<crate::ground_bake::GroundBaker>,
    /// Last-used target set, keyed on (width, height).
    targets: Option<SizedTargets>,
}

/// Persistent GPU half: one adapter/device/pipeline set reused across calls.
pub struct Renderer {
    #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
    profile: std::cell::RefCell<Vec<serde_json::Value>>,
    state: DeviceState,
    lost: Arc<AtomicBool>,
    uncaptured: Arc<Mutex<Option<String>>>,
    power: wgpu::PowerPreference,
    generation: u64,
    counters: Counters,
}

/// One fully resolved plan entry: per-view options (R15 output overrides
/// already applied), the per-view encode format, and the prepared camera and
/// overlay layout.
pub(crate) struct PlanEntry {
    pub(crate) id: String,
    pub(crate) options: RenderOptions,
    pub(crate) format: ImageFormat,
    pub(crate) prepared: crate::capture_overlay::PreparedView,
}

/// Per-view stage timings produced by the plan executor (zero when no clock).
#[derive(Clone, Copy, Default)]
pub(crate) struct ViewTimings {
    /// Milliseconds. GPU render, resolve, and pixel readback for this view.
    pub(crate) render: f64,
    /// Milliseconds. Annotation stamping (zero when nothing is stamped).
    pub(crate) overlay: f64,
    /// Milliseconds. Image encoding in this view's format.
    pub(crate) encode: f64,
}

/// An explicit destroy() is the caller's own teardown, not a loss.
fn note_device_lost(
    lost: &AtomicBool,
    captured: &Mutex<Option<String>>,
    reason: wgpu::DeviceLostReason,
    message: &str,
) {
    if !matches!(reason, wgpu::DeviceLostReason::Destroyed) {
        captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(|| format!("device lost ({reason:?}): {message}"));
        lost.store(true, Ordering::Release);
    }
}

/// What glibc hands a default-attribute thread through `RLIMIT_STACK`, and the
/// size [`raise_default_thread_stack`] gives musl's process-wide default. Also
/// musl's own ceiling for that default, which clamps anything larger.
#[cfg(all(target_os = "linux", target_env = "musl"))]
const DRIVER_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

#[cfg(all(target_os = "linux", target_env = "musl"))]
unsafe extern "C" {
    // musl 1.1.21 and later. The libc crate declares neither for musl targets,
    // so both are named here rather than imported.
    fn pthread_getattr_default_np(attr: *mut libc::pthread_attr_t) -> libc::c_int;
    fn pthread_setattr_default_np(attr: *const libc::pthread_attr_t) -> libc::c_int;
}

/// Raise musl's process-wide default thread stack to
/// [`DRIVER_THREAD_STACK_BYTES`], never shrinking a larger default. Reports
/// whether the default moved.
///
/// musl gives a default-attribute thread 128 KiB where glibc gives it
/// `RLIMIT_STACK`, and mesa's `u_thread_create` passes no attributes at all, so
/// lavapipe's `util_queue` worker — the thread that JIT-compiles a shader
/// variant on first draw — inherits that 128 KiB. LLVM 22's AArch64
/// `AsmPrinter::doFinalization` overruns it and the host process dies with
/// SIGSEGV mid-render (Alpine 3.24, mesa 26.1.6, LLVM 22.1.3; a 256 KiB
/// default still faults, 512 KiB and above survive). Matching glibc is what
/// makes the musl render agree with every other host.
///
/// The new default is process-global for threads created after it with default
/// attributes. Rust pins its own 2 MiB on the threads it spawns and libuv sizes
/// its pool from `RLIMIT_STACK`, so in practice only the driver's threads move.
///
/// One way, and idempotent: musl's own default only ever grows, and it clamps
/// to [`DRIVER_THREAD_STACK_BYTES`], so a second call finds the target already
/// in place. The read is what states that here rather than borrowing it.
///
/// Delete once mesa sizes `util_queue` thread stacks itself on musl.
#[cfg(all(target_os = "linux", target_env = "musl"))]
fn raise_default_thread_stack() -> bool {
    let mut attr = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
    let mut size = 0;
    unsafe {
        if pthread_getattr_default_np(attr.as_mut_ptr()) != 0 {
            return false;
        }
        let mut attr = attr.assume_init();
        let raised = libc::pthread_attr_getstacksize(&attr, &mut size) == 0
            && size < DRIVER_THREAD_STACK_BYTES
            && libc::pthread_attr_setstacksize(&mut attr, DRIVER_THREAD_STACK_BYTES) == 0
            && pthread_setattr_default_np(&attr) == 0;
        libc::pthread_attr_destroy(&mut attr);
        raised
    }
}

pub(crate) async fn request_adapter(
    power: wgpu::PowerPreference,
) -> Result<wgpu::Adapter, RenderError> {
    // Ahead of the instance, because the raise only reaches threads created
    // after it and the Vulkan driver spawns its own out of the instance. Best
    // effort: a refusal leaves musl's default in place and the render proceeds
    // exactly as it would have without this call.
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    {
        static RAISED: std::sync::Once = std::sync::Once::new();
        RAISED.call_once(|| {
            let _ = raise_default_thread_stack();
        });
    }
    #[cfg(target_arch = "wasm32")]
    let backends = wgpu::Backends::BROWSER_WEBGPU;
    #[cfg(not(target_arch = "wasm32"))]
    let backends = wgpu::Backends::PRIMARY;
    // Surface-less by construction: no display handle, ever.
    let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    instance_descriptor.backends = backends;
    let instance = wgpu::Instance::new(instance_descriptor);
    instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: power,
            ..Default::default()
        })
        .await
        .map_err(adapter_error)
}

fn adapter_error(error: wgpu::RequestAdapterError) -> RenderError {
    RenderError::AdapterUnavailable(error.to_string())
}

fn gpu_error(context: &str, error: impl Display) -> RenderError {
    RenderError::Gpu(format!("{context}: {error}"))
}

fn request_device_error(error: wgpu::RequestDeviceError) -> RenderError {
    gpu_error("request_device", error)
}

#[cfg(not(target_arch = "wasm32"))]
fn poll_error(error: wgpu::PollError) -> RenderError {
    gpu_error("poll", error)
}

fn map_error(error: wgpu::BufferAsyncError, captured: Option<RenderError>) -> RenderError {
    captured.unwrap_or_else(|| gpu_error("map_async", error))
}

fn mapped_range_error(error: wgpu::MapRangeError) -> RenderError {
    gpu_error("mapped range", error)
}

/// Resolve fitted or fixed camera framing into WebGPU view/projection matrices.
#[cfg(test)]
pub(crate) fn camera_state(scene: &glb::Scene, options: &RenderOptions) -> CameraState {
    camera_state_with_bounds(
        &mut glb::UniquePositions::new(scene),
        options,
        scene.presented_bounds(options),
    )
}

pub(crate) fn camera_state_with_bounds(
    scene: &mut glb::UniquePositions<'_>,
    options: &RenderOptions,
    bounds: Option<([f32; 3], [f32; 3])>,
) -> CameraState {
    let (min, max) = bounds.unwrap_or(([-1.0; 3], [1.0; 3]));
    let min = Vec3::from(min);
    let max = Vec3::from(max);
    let center = (min + max) * 0.5;
    let mut radius = (max - center).length();
    if radius <= 0.0 || radius.is_nan() {
        // Matches resetCamera's degenerate-geometry fallback.
        radius = 1000.0;
    }

    let aspect = options.width as f32 / options.height as f32;
    match &options.camera {
        RenderCamera::Fit {
            direction,
            up,
            padding_factor,
            projection,
        } => {
            let direction = Vec3::from(*direction).normalize();
            let up = Vec3::from(*up).normalize();
            let (eye, target) = match projection {
                CameraProjection::Perspective {
                    vertical_field_of_view_deg,
                    ..
                } => fitted_perspective_pose(
                    scene,
                    options,
                    center,
                    (direction, up),
                    (vertical_field_of_view_deg.to_radians(), aspect),
                    *padding_factor,
                    radius,
                ),
                CameraProjection::Orthographic { .. } => {
                    let fov = 45f32.to_radians();
                    let standard_fov = 60f32.to_radians();
                    let distance = radius * 2.0 * ((standard_fov / 2.0).tan() / (fov / 2.0).tan());
                    fitted_orthographic_pose(scene, options, center, direction, up, distance)
                }
            };
            let view = glam::camera::rh::view::look_at_mat4(eye, target, up);
            let extents = match projection {
                CameraProjection::Orthographic { .. } => {
                    camera_extents::<true>(scene, options, view)
                }
                CameraProjection::Perspective { .. } => {
                    camera_extents::<false>(scene, options, view)
                }
            };
            let (near, far) = extents.clip_planes((eye - target).length());
            let projection = match projection {
                CameraProjection::Orthographic { .. } => {
                    let (half_width, half_height) =
                        extents.orthographic_half_extents(aspect, *padding_factor, radius);
                    glam::camera::rh::proj::directx::orthographic(
                        -half_width,
                        half_width,
                        -half_height,
                        half_height,
                        near,
                        far,
                    )
                }
                CameraProjection::Perspective {
                    vertical_field_of_view_deg,
                    ..
                } => glam::camera::rh::proj::directx::perspective(
                    vertical_field_of_view_deg.to_radians(),
                    aspect,
                    near,
                    far,
                ),
            };
            CameraState {
                projection,
                view,
                forward: (target - eye).normalize_or_zero(),
                target_depth: -view.transform_point3(center).z,
            }
        }
        RenderCamera::Fixed {
            position,
            target,
            up,
            projection,
            clipping,
        } => {
            let eye = Vec3::from(*position);
            let target = Vec3::from(*target);
            let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::from(*up));
            let extents = camera_extents::<false>(scene, options, view);
            let derived_clipping = extents.clip_planes((eye - target).length());
            let (near, far) = clipping.map_or(derived_clipping, |planes| {
                // The derived near plane only tightens range in front of every
                // vertex. Once geometry reaches the camera plane, a triangle can
                // cross it nearer than any vertex, so the caller's near stands.
                let derived_near = if extents.reaches_camera_plane {
                    planes.near
                } else {
                    derived_clipping.0
                };
                let visible = (
                    planes.near.max(derived_near),
                    planes.far.min(derived_clipping.1),
                );
                if visible.0 < visible.1 {
                    visible
                } else {
                    (planes.near, planes.far)
                }
            });
            let projection = match projection {
                CameraProjection::Perspective {
                    vertical_field_of_view_deg,
                    zoom,
                } => {
                    let base = vertical_field_of_view_deg.to_radians();
                    let effective = 2.0 * ((base * 0.5).tan() / zoom).atan();
                    glam::camera::rh::proj::directx::perspective(effective, aspect, near, far)
                }
                CameraProjection::Orthographic {
                    vertical_span: Some(vertical_span),
                    zoom,
                } => {
                    let half_height = vertical_span / (2.0 * zoom);
                    let half_width = half_height * aspect;
                    glam::camera::rh::proj::directx::orthographic(
                        -half_width,
                        half_width,
                        -half_height,
                        half_height,
                        near,
                        far,
                    )
                }
                CameraProjection::Orthographic {
                    vertical_span: None,
                    ..
                } => unreachable!("fixed orthographic cameras resolve a vertical span"),
            };
            CameraState {
                projection,
                view,
                forward: (target - eye).normalize_or_zero(),
                target_depth: -view.transform_point3(target).z,
            }
        }
    }
}

fn for_each_camera_position(
    scene: &mut glb::UniquePositions<'_>,
    options: &RenderOptions,
    mut visit: impl FnMut(Vec3),
) {
    scene
        .for_each_position(options, &mut visit)
        .expect("parsed draw positions remain finite");
}

fn camera_basis(direction: Vec3, up: Vec3) -> (Vec3, Vec3) {
    let forward = -direction;
    let right = forward.cross(up).normalize();
    (right, right.cross(forward).normalize())
}

fn fitted_perspective_pose(
    scene: &mut glb::UniquePositions<'_>,
    options: &RenderOptions,
    center: Vec3,
    (direction, requested_up): (Vec3, Vec3),
    (fov, aspect): (f32, f32),
    padding: f32,
    radius: f32,
) -> (Vec3, Vec3) {
    let (right, up) = camera_basis(direction, requested_up);
    let vertical_tangent = (fov * 0.5).tan() * padding.max(0.001);
    let horizontal_tangent = vertical_tangent * aspect;
    let mut max_x_plus = f32::NEG_INFINITY;
    let mut min_x_minus = f32::INFINITY;
    let mut max_y_plus = f32::NEG_INFINITY;
    let mut min_y_minus = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    for_each_camera_position(scene, options, |position| {
        let offset = position - center;
        let x = offset.dot(right);
        let y = offset.dot(up);
        let z = offset.dot(direction);
        max_x_plus = max_x_plus.max(x + horizontal_tangent * z);
        min_x_minus = min_x_minus.min(x - horizontal_tangent * z);
        max_y_plus = max_y_plus.max(y + vertical_tangent * z);
        min_y_minus = min_y_minus.min(y - vertical_tangent * z);
        max_z = max_z.max(z);
    });
    let distance_x = (max_x_plus - min_x_minus) / (2.0 * horizontal_tangent);
    let distance_y = (max_y_plus - min_y_minus) / (2.0 * vertical_tangent);
    let distance = distance_x
        .max(distance_y)
        .max(max_z + (radius * 0.001).max(f32::MIN_POSITIVE));
    let shift_x = (max_x_plus + min_x_minus) * 0.5;
    let shift_y = (max_y_plus + min_y_minus) * 0.5;
    let target = center + right * shift_x + up * shift_y;
    (target + direction * distance, target)
}

fn fitted_orthographic_pose(
    scene: &mut glb::UniquePositions<'_>,
    options: &RenderOptions,
    center: Vec3,
    direction: Vec3,
    requested_up: Vec3,
    distance: f32,
) -> (Vec3, Vec3) {
    let (right, up) = camera_basis(direction, requested_up);
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for_each_camera_position(scene, options, |position| {
        let offset = position - center;
        let x = offset.dot(right);
        let y = offset.dot(up);
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    });
    let target = center + right * ((min_x + max_x) * 0.5) + up * ((min_y + max_y) * 0.5);
    (target + direction * distance, target)
}

// Independent reductions over the same view-space positions share one transform.
// Perspective/fixed cameras specialize away the unneeded XY reduction.
struct CameraExtents {
    nearest: f32,
    farthest: f32,
    max_x: f32,
    max_y: f32,
    /// Some position lies on or behind the camera plane.
    reaches_camera_plane: bool,
}

fn camera_extents<const INCLUDE_XY: bool>(
    scene: &mut glb::UniquePositions<'_>,
    options: &RenderOptions,
    view: Mat4,
) -> CameraExtents {
    let mut extents = CameraExtents {
        nearest: f32::INFINITY,
        farthest: 0.0,
        max_x: 0.0,
        max_y: 0.0,
        reaches_camera_plane: false,
    };
    for_each_camera_position(scene, options, |position| {
        let camera = if INCLUDE_XY {
            // Evaluate only XYZ, preserving glam's transform_point3 addition order.
            // The explicit lanes reduce measured orthographic planning cost without
            // caching world positions or changing fitted bounds and clip planes.
            let x = view.x_axis.x * position.x;
            let x = view.y_axis.x * position.y + x;
            let x = view.z_axis.x * position.z + x;
            let x = view.w_axis.x + x;
            let y = view.x_axis.y * position.x;
            let y = view.y_axis.y * position.y + y;
            let y = view.z_axis.y * position.z + y;
            let y = view.w_axis.y + y;
            let z = view.x_axis.z * position.x;
            let z = view.y_axis.z * position.y + z;
            let z = view.z_axis.z * position.z + z;
            let z = view.w_axis.z + z;
            Vec3::new(x, y, z)
        } else {
            // Preserve glam's transform_point3 addition order, but compute only
            // the depth lane. Reassociation can change the fitted clip planes.
            let z = view.x_axis.z * position.x;
            let z = view.y_axis.z * position.y + z;
            let z = view.z_axis.z * position.z + z;
            let z = view.w_axis.z + z;
            Vec3::new(0.0, 0.0, z)
        };
        let depth = -camera.z;
        if depth > 0.0 {
            extents.nearest = extents.nearest.min(depth);
            extents.farthest = extents.farthest.max(depth);
        } else {
            extents.reaches_camera_plane = true;
        }
        if INCLUDE_XY {
            extents.max_x = extents.max_x.max(camera.x.abs());
            extents.max_y = extents.max_y.max(camera.y.abs());
        }
    });
    extents
}

impl CameraExtents {
    fn clip_planes(&self, fallback_depth: f32) -> (f32, f32) {
        if self.farthest <= 0.0 {
            let depth = fallback_depth.max(1.0);
            return (depth * 0.001, depth * 2.0);
        }
        let near = (self.nearest * 0.5)
            .max(self.farthest * 1e-6)
            .max(f32::MIN_POSITIVE);
        (near, (self.farthest * 2.0).max(near * 2.0))
    }

    fn orthographic_half_extents(&self, aspect: f32, padding: f32, radius: f32) -> (f32, f32) {
        let safe_padding = padding.max(0.001);
        let minimum = (radius * 0.001).max(f32::MIN_POSITIVE);
        let mut half_width = (self.max_x / safe_padding).max(minimum);
        let mut half_height = (self.max_y / safe_padding).max(minimum);
        if half_width / half_height < aspect {
            half_width = half_height * aspect;
        } else {
            half_height = half_width / aspect;
        }
        (half_width, half_height)
    }
}

#[cfg(test)]
fn position_clip_planes(
    scene: &mut glb::UniquePositions<'_>,
    options: &RenderOptions,
    view: Mat4,
    fallback_depth: f32,
) -> (f32, f32) {
    camera_extents::<false>(scene, options, view).clip_planes(fallback_depth)
}

// The one definition of the `Frame` uniform (see `shader.wgsl`): two mat4 and
// a viewport vec4, then eight Lights at a 32-byte stride, a 16-byte lighting
// tail, `MAX_SECTION_PLANES` section planes, a 16-byte section tail, 16-byte
// background, 16-byte display control (AO exponent, tone mapping operator,
// light-source threshold, point and spot light count), 16-byte line colour and
// `MAX_POSITIONAL_LIGHTS` point and spot lights at a 48-byte stride. 800 bytes
// at eight planes.
const FRAME_LIGHTS: usize = 36;
const FRAME_LIGHT_STRIDE: usize = 8;
const FRAME_TAIL: usize = 100;
const FRAME_SECTION_PLANES: usize = 104;
const FRAME_SECTION_TAIL: usize = FRAME_SECTION_PLANES + MAX_SECTION_PLANES * 4;
const FRAME_POSITIONAL: usize = FRAME_SECTION_TAIL + 16;
const FRAME_POSITIONAL_STRIDE: usize = 12;
const FRAME_GROUND: usize =
    FRAME_POSITIONAL + crate::MAX_POSITIONAL_LIGHTS * FRAME_POSITIONAL_STRIDE;
const FRAME_FLOATS: usize = FRAME_GROUND + 8;

/// The view's point and spot lights in world space: the rig's, then those
/// derived from light sources.
fn world_lights(
    camera: CameraState,
    options: &RenderOptions,
    derived: &[crate::PositionalLight],
) -> Vec<crate::PositionalLight> {
    let to_world = camera.view.inverse();
    let view_space = options.lighting.space != crate::LightingSpace::World;
    options
        .lighting
        .positional
        .iter()
        .map(|light| {
            if !view_space {
                return *light;
            }
            crate::PositionalLight {
                position: to_world
                    .transform_point3(Vec3::from(light.position))
                    .to_array(),
                spot: light.spot.map(|cone| crate::SpotCone {
                    direction: to_world
                        .transform_vector3(Vec3::from(cone.direction))
                        .to_array(),
                    ..cone
                }),
                ..*light
            }
        })
        .chain(derived.iter().copied())
        .collect()
}

/// `derived` are the view's lights from light sources, in world space; they
/// follow the rig's own point and spot lights.
fn frame_uniform(
    camera: CameraState,
    options: &RenderOptions,
    derived: &[crate::PositionalLight],
) -> [f32; FRAME_FLOATS] {
    let lighting = &options.lighting;
    let mut data = [0f32; FRAME_FLOATS];
    data[..16].copy_from_slice(&(camera.projection * camera.view).to_cols_array());
    data[16..32].copy_from_slice(&camera.view.to_cols_array());
    data[32..FRAME_LIGHTS].copy_from_slice(&[
        options.width as f32,
        options.height as f32,
        line_width_px(options),
        crate::section::stripe_spacing(camera, camera_projection_kind(&options.camera)),
    ]);
    // World-space rigs are rotated into view space here, once per view, so
    // the shader stays view-space and never learns the difference. The
    // camera-relative headlamp takes the first slot.
    let mut count = 0u32;
    for (index, (direction, color)) in lighting
        .view_lights(|direction| {
            camera
                .view
                .transform_vector3(Vec3::from(direction))
                .to_array()
        })
        .into_iter()
        .enumerate()
    {
        let base = FRAME_LIGHTS + index * FRAME_LIGHT_STRIDE;
        data[base..base + 3].copy_from_slice(&Vec3::from(direction).normalize_or_zero().to_array());
        data[base + 4..base + 7].copy_from_slice(&color);
        count += 1;
    }
    // The light count rides in the same f32 array by bit pattern.
    data[FRAME_TAIL] = f32::from_bits(count);
    data[FRAME_TAIL + 1] = lighting.ambient;
    data[FRAME_TAIL + 2] = lighting.exposure;
    // Environment radiance multiplier; zero switches the environment off.
    data[FRAME_TAIL + 3] = if lighting.environment {
        lighting.environment_intensity
    } else {
        0.0
    };
    data[FRAME_SECTION_TAIL + 3] = f32::from_bits(u32::from(
        camera_projection_kind(&options.camera) == Projection::Orthographic,
    ));
    let background = clear_color(options);
    data[FRAME_SECTION_TAIL + 4..FRAME_SECTION_TAIL + 8].copy_from_slice(&[
        background.r as f32,
        background.g as f32,
        background.b as f32,
        background.a as f32,
    ]);
    // The AO passes apply the visibility exponent before denoising, as GTAO does.
    data[FRAME_SECTION_TAIL + 8] = 1.0;
    // The light-source threshold `mesh_emission.wgsl` gates emission with.
    data[FRAME_SECTION_TAIL + 10] = options.emitter_threshold;
    data[FRAME_SECTION_TAIL + 9] = f32::from_bits(match options.tone_mapping {
        crate::ToneMapping::Neutral => 0u32,
        crate::ToneMapping::Aces => 1,
        crate::ToneMapping::Linear => 2,
        crate::ToneMapping::None => 3,
    });
    // Point and spot lights in view space: position and the cone's outer
    // cosine, axis and inner cosine, then colour times intensity and whether
    // the cone applies. three's `SpotLight` fades over
    // `smoothstep(cos(angle), cos(angle × (1 − penumbra)), cos θ)`.
    let world_space = lighting.space == crate::LightingSpace::World;
    let positional = lighting
        .positional
        .iter()
        .map(|light| (light, world_space))
        .chain(derived.iter().map(|light| (light, true)))
        .take(crate::MAX_POSITIONAL_LIGHTS);
    let mut positional_count = 0u32;
    for (index, (light, world)) in positional.enumerate() {
        let position = Vec3::from(light.position);
        let position = if world {
            camera.view.transform_point3(position)
        } else {
            position
        };
        let (axis, outer, inner, spot) = light.spot.map_or((Vec3::ZERO, -1.0, -1.0, 0.0), |cone| {
            let axis = Vec3::from(cone.direction);
            let axis = if world {
                camera.view.transform_vector3(axis)
            } else {
                axis
            };
            let angle = cone.angle_degrees.to_radians();
            (
                axis.normalize_or_zero(),
                angle.cos(),
                (angle * (1.0 - cone.penumbra)).cos(),
                1.0,
            )
        });
        let base = FRAME_POSITIONAL + index * FRAME_POSITIONAL_STRIDE;
        data[base..base + FRAME_POSITIONAL_STRIDE].copy_from_slice(&[
            position.x,
            position.y,
            position.z,
            outer,
            axis.x,
            axis.y,
            axis.z,
            inner,
            light.color[0] * light.intensity,
            light.color[1] * light.intensity,
            light.color[2] * light.intensity,
            spot,
        ]);
        positional_count += 1;
    }
    data[FRAME_SECTION_TAIL + 11] = f32::from_bits(positional_count);
    // Linear line colour; a negative alpha keeps each line's authored material colour.
    data[FRAME_SECTION_TAIL + 12..FRAME_SECTION_TAIL + 16].copy_from_slice(
        &options.line_color.map_or([0.0, 0.0, 0.0, -1.0], |color| {
            [
                srgb_to_linear(color[0]) as f32,
                srgb_to_linear(color[1]) as f32,
                srgb_to_linear(color[2]) as f32,
                color[3],
            ]
        }),
    );
    if let Some(sections) = &options.sections {
        // Clamped the way the light rig is: `RenderOptions` is public, so the
        // uniform's fixed array is the authority even when validation is not.
        for (index, plane) in sections.planes.iter().take(MAX_SECTION_PLANES).enumerate() {
            let base = FRAME_SECTION_PLANES + index * 4;
            let normal = Vec3::from(plane.normal).normalize();
            data[base..base + 3].copy_from_slice(&normal.to_array());
            data[base + 3] = -normal.dot(Vec3::from(plane.point));
        }
        data[FRAME_SECTION_TAIL] =
            f32::from_bits(sections.planes.len().min(MAX_SECTION_PLANES) as u32);
        data[FRAME_SECTION_TAIL + 1] = f32::from_bits(u32::from(sections.clip_surfaces));
        data[FRAME_SECTION_TAIL + 2] = f32::from_bits(u32::from(sections.clip_lines));
    }
    data
}

fn camera_projection_kind(camera: &RenderCamera) -> Projection {
    match camera {
        RenderCamera::Fit { projection, .. } | RenderCamera::Fixed { projection, .. } => {
            projection.kind()
        }
    }
}

fn line_width_px(options: &RenderOptions) -> f32 {
    options.line_width
}

fn draw_surface(pass: &mut wgpu::RenderPass<'_>, instance: &GpuInstance, mesh: &GpuMesh) {
    pass.set_bind_group(2, &instance.bind_group, &[]);
    pass.set_bind_group(1, &mesh.bind_group, &[]);
    pass.set_vertex_buffer(0, mesh.positions.slice(..));
    pass.set_vertex_buffer(1, mesh.normals.slice(..));
    pass.set_vertex_buffer(2, mesh.surface_attributes.slice(..));
    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(0..mesh.index_count, 0, 0..1);
}

fn draw_lines(pass: &mut wgpu::RenderPass<'_>, scene: &SceneBuffers, options: &RenderOptions) {
    for instance in &scene.gpu_instances {
        let asset = &scene.gpu_assets[instance.mesh_index];
        pass.set_bind_group(2, &instance.bind_group, &[]);
        for lines in &asset.lines {
            if !primitive_selected(
                options,
                instance.source_node_index,
                asset.source_mesh_index,
                lines.source_primitive_index,
            ) {
                continue;
            }
            pass.set_bind_group(1, &lines.bind_group, &[]);
            pass.set_vertex_buffer(0, lines.segments.slice(..));
            pass.draw(0..8, 0..lines.segment_count);
        }
    }
}

pub(crate) fn primitive_selected(
    options: &RenderOptions,
    node_index: usize,
    mesh_index: usize,
    primitive_index: usize,
) -> bool {
    options.visible_primitives.as_ref().is_none_or(|visible| {
        visible.contains(&crate::PrimitiveRef {
            node_index,
            mesh_index,
            primitive_index,
        })
    })
}

/// sRGB EOTF: `RenderOptions::background` is authored in sRGB, but wgpu clear
/// colors are linear (the sRGB target re-encodes on write).
fn srgb_to_linear(channel: f32) -> f64 {
    let channel = f64::from(channel.clamp(0.0, 1.0));
    if channel <= 0.040_45 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn clear_color(options: &RenderOptions) -> wgpu::Color {
    options
        .background
        .map_or(wgpu::Color::TRANSPARENT, |bg| wgpu::Color {
            r: srgb_to_linear(bg[0]),
            g: srgb_to_linear(bg[1]),
            b: srgb_to_linear(bg[2]),
            a: f64::from(bg[3].clamp(0.0, 1.0)),
        })
}

/// The render module, with `fs_mesh`'s targets from `mesh_targets`: colour
/// only (`mesh_color.wgsl`), or colour and light-source emission
/// (`mesh_emission.wgsl`) in a second module built only for scenes with a
/// visible source. Keeping the surface body inline in one entry point keeps
/// its pipelines as quick to compile as before the emission target existed.
fn render_shader(device: &wgpu::Device, mesh_targets: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("render-core"),
        source: wgpu::ShaderSource::Wgsl(
            [
                include_str!("shader.wgsl"),
                include_str!("physical.wgsl"),
                include_str!("lighting.wgsl"),
                mesh_targets,
            ]
            .concat()
            .into(),
        ),
    })
}

/// The modules one pipeline pair compiles from: `mesh` draws the surfaces,
/// `common` everything else.
struct PipelineShaders<'a> {
    common: &'a wgpu::ShaderModule,
    mesh: &'a wgpu::ShaderModule,
}

/// A pipeline pair's surface pipelines, opaque or blended and with per-vertex
/// or constant attributes, each compiled on its first draw. A scene draws one
/// or two of the four; compiling the uber-shader for the others costs seconds
/// on a software adapter and nothing it renders.
struct SurfacePipelines {
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    line_width_px: f32,
    wireframe: bool,
    features: ShaderFeatures,
    emission: EmissionPasses,
    /// By `blend | constant << 1`.
    compiled: [std::sync::OnceLock<wgpu::RenderPipeline>; 4],
}

impl SurfacePipelines {
    fn get(&self, device: &wgpu::Device, blend: bool, constant: bool) -> &wgpu::RenderPipeline {
        self.compiled[usize::from(blend) | usize::from(constant) << 1]
            .get_or_init(|| self.create(device, blend, constant))
    }

    fn create(&self, device: &wgpu::Device, blend: bool, constant: bool) -> wgpu::RenderPipeline {
        let Self {
            module,
            layout,
            line_width_px,
            wireframe,
            features,
            emission,
            ..
        } = self;
        let position_layout = wgpu::VertexBufferLayout {
            array_stride: 12,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        let normal_layout = wgpu::VertexBufferLayout {
            array_stride: 12,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![1 => Float32x3],
        };
        let surface_layout = wgpu::VertexBufferLayout {
            array_stride: 64,
            step_mode: if constant {
                wgpu::VertexStepMode::Instance
            } else {
                wgpu::VertexStepMode::Vertex
            },
            attributes: &wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4],
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_mesh"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(position_layout),
                    Some(normal_layout),
                    Some(surface_layout),
                ],
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs_mesh"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[
                        ("TEXTURE_MASK", f64::from(features.texture_mask)),
                        ("CLEARCOAT", f64::from(u32::from(features.clearcoat))),
                        (
                            "ANISOTROPY_SHEEN",
                            f64::from(u32::from(features.anisotropy_sheen)),
                        ),
                        (
                            "GROUND_OCCLUSION",
                            f64::from(u32::from(features.ground_occlusion)),
                        ),
                        ("TRANSMISSION", f64::from(u32::from(features.transmission))),
                        ("IRIDESCENCE", f64::from(u32::from(features.iridescence))),
                    ],
                    ..Default::default()
                },
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: HDR_FORMAT,
                        blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    // The light-source target, source-over as in `create_pipeline_pair`.
                    Some(wgpu::ColorTargetState {
                        format: HDR_FORMAT,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                ][..if emission.target { 2 } else { 1 }],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                // CAD solids are frequently marked doubleSided by the kernels.
                cull_mode: None,
                ..Default::default()
            },
            // Wireframe surfaces take a slope-scaled polygon offset (the classic CAD
            // shaded+wireframe move) instead of lines being pulled forward: the edge
            // quad is expanded in screen space at the segment's depth, so wherever it
            // overhangs a nearer surface — grazing walls near silhouettes, bores,
            // ridges seen edge-on — a constant line-side bias loses to the surface's
            // depth gradient and the stroke gets chewed to a hairline. Pushing each
            // surface back by its own screen-space depth slope covers that overhang at
            // any resolution. The margin is the viewer's (`syncGltfSurfaceDepthBias`
            // on WebGPU): half the stroke plus the half pixel by which a fragment's
            // centre, where depth is tested, can sit past the stroke's edge, two
            // constant steps, and no clamp. Surface-only renders use the unbiased
            // state.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(!blend),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: if *wireframe {
                    wgpu::DepthBiasState {
                        constant: 2,
                        // Any slope margin still lets a hidden edge lying just behind a
                        // nearly coplanar face show through. The exact alternative is a
                        // spine test (Cole & Finkelstein, "Two Fast Methods for
                        // High-Quality Line Visibility", TVCG 2010): read the AO pass's
                        // opaque depth in `fs_line` at the stroke's centre line and
                        // discard when the surface is nearer, so the whole stroke width
                        // takes its spine's visibility and this bias can drop to the
                        // constant. It needs that depth pass whenever lines draw.
                        slope_scale: line_width_px * 0.5 + 0.5,
                        clamp: 0.0,
                    }
                } else {
                    wgpu::DepthBiasState::default()
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }
}

fn create_pipeline_pair(
    device: &wgpu::Device,
    shaders: PipelineShaders<'_>,
    pipeline_layout: &wgpu::PipelineLayout,
    line_width_px: f32,
    wireframe: bool,
    features: ShaderFeatures,
    emission: EmissionPasses,
) -> PipelinePair {
    // Fat lines: one instance per segment carrying both endpoints; the vertex
    // shader expands each into a screen-space body quad plus two end rows
    // (8-vertex triangle strip) that `fs_line` covers analytically.
    let segment_layout = wgpu::VertexBufferLayout {
        array_stride: 24,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
    };

    let color_target = Some(wgpu::ColorTargetState {
        format: HDR_FORMAT,
        // Straight-alpha over on a transparent clear.
        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    });
    // The light-source target blends source-over (three's `NormalBlending`):
    // its alpha is 0 for glass and blended surfaces that emit nothing, else 1.
    let emission_target = |write_mask| {
        Some(wgpu::ColorTargetState {
            format: HDR_FORMAT,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask,
        })
    };
    // Edges drawn among the surfaces, for glass to refract, leave the
    // light-source target alone.
    let surface_line_targets = [
        color_target.clone(),
        emission_target(wgpu::ColorWrites::empty()),
    ];
    // Edges blend over the surfaces without writing depth, like the viewer's.
    let line_depth_state = Some(wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(false),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    });
    // Single-sample, as the viewer renders: surfaces take FXAA and edges
    // their analytic coverage instead of multisampling.
    let multisample = wgpu::MultisampleState::default();

    // ponytail: pipelines compiled sequentially on purpose — llvmpipe SIGSEGVs
    // under concurrent pipeline compilation (bevy #13708).
    let make_line = |targets: &[Option<wgpu::ColorTargetState>]| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("line"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shaders.common,
                entry_point: Some("vs_line"),
                compilation_options: Default::default(),
                buffers: &[Some(segment_layout.clone())],
            },
            fragment: Some(wgpu::FragmentState {
                module: shaders.common,
                entry_point: Some("fs_line"),
                compilation_options: Default::default(),
                targets,
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: line_depth_state.clone(),
            multisample,
            multiview_mask: None,
            cache: None,
        })
    };
    let line = make_line(std::slice::from_ref(&color_target));
    let surface_line = if emission.target {
        make_line(&surface_line_targets)
    } else {
        line.clone()
    };

    let cap_layout = wgpu::VertexBufferLayout {
        array_stride: 60,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x2,
            2 => Float32x4,
            3 => Float32x4,
            4 => Float32x2
        ],
    };
    let make_cap = |label, target: &wgpu::ColorTargetState, depth_write| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shaders.common,
                entry_point: Some("vs_cap"),
                compilation_options: Default::default(),
                buffers: &[Some(cap_layout.clone())],
            },
            fragment: Some(wgpu::FragmentState {
                module: shaders.common,
                entry_point: Some("fs_cap"),
                compilation_options: Default::default(),
                targets: &[Some(target.clone())],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample,
            multiview_mask: None,
            cache: None,
        })
    };
    let cap = make_cap(
        "section cap",
        color_target.as_ref().expect("colour target"),
        true,
    );
    // Caps hide the surfaces behind them from the bloom too: they clear the
    // light-source target by their coverage, as they cover the colour.
    let cap_mask = emission.glow.then(|| {
        let clear = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let target = wgpu::ColorTargetState {
            format: HDR_FORMAT,
            blend: Some(wgpu::BlendState {
                color: clear,
                alpha: clear,
            }),
            write_mask: wgpu::ColorWrites::ALL,
        };
        make_cap("section cap light-source mask", &target, false)
    });

    // Fullscreen passes: the display transform (surfaces to `composite_scene`
    // frame), opaque mips, FXAA (both depth-tested passes share the geometry
    // depth, so they declare it), and the background composite to the output.
    let fullscreen = |label, entry_point, format, depth: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shaders.common,
                entry_point: Some("vs_screen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: shaders.common,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: depth.then_some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample,
            multiview_mask: None,
            cache: None,
        })
    };
    PipelinePair {
        surfaces: SurfacePipelines {
            module: shaders.mesh.clone(),
            layout: pipeline_layout.clone(),
            line_width_px,
            wireframe,
            features,
            emission,
            compiled: Default::default(),
        },
        screen: fullscreen(
            "HDR display transform",
            if emission.lift {
                "fs_screen_emission"
            } else {
                "fs_screen"
            },
            HDR_FORMAT,
            true,
        ),
        mip: fullscreen("transmission mip", "fs_mip", HDR_FORMAT, false),
        fxaa: fullscreen("surface FXAA", "fs_fxaa", HDR_FORMAT, true),
        output: fullscreen(
            "output composite",
            if emission.glow {
                "fs_output_glow"
            } else {
                "fs_output"
            },
            COLOR_FORMAT,
            false,
        ),
        cap,
        cap_mask,
        line,
        surface_line,
    }
}

/// The AO depth pass's normal attachment: the viewer's compact octahedral
/// encoding, two UNORM channels with zero reserved for the background.
const AO_NORMAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;
const IMPLICIT_TARGETS: crate::implicit::ImplicitTargets = crate::implicit::ImplicitTargets {
    hdr: HDR_FORMAT,
    depth: DEPTH_FORMAT,
    ao_normal: AO_NORMAL_FORMAT,
};

fn create_ao_pipelines(
    device: &wgpu::Device,
    mesh_shader: &wgpu::ShaderModule,
    mesh_layout: &wgpu::PipelineLayout,
    texture_mask: u32,
) -> AoPipelines {
    let position = wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
    };
    let normal = wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![1 => Float32x3],
    };
    let attributes = wgpu::VertexBufferLayout {
        array_stride: 64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4],
    };
    let make_depth_mesh = |constant: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("AO opaque depth"),
            layout: Some(mesh_layout),
            vertex: wgpu::VertexState {
                module: mesh_shader,
                entry_point: Some("vs_mesh"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(position.clone()),
                    Some(normal.clone()),
                    Some(wgpu::VertexBufferLayout {
                        step_mode: if constant {
                            wgpu::VertexStepMode::Instance
                        } else {
                            wgpu::VertexStepMode::Vertex
                        },
                        ..attributes.clone()
                    }),
                ],
            },
            fragment: Some(wgpu::FragmentState {
                module: mesh_shader,
                entry_point: Some("fs_ao_depth"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("TEXTURE_MASK", f64::from(texture_mask))],
                    ..Default::default()
                },
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::R32Float,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: AO_NORMAL_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                ],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    let depth_mesh = make_depth_mesh(false);
    let depth_constant_mesh = make_depth_mesh(true);

    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("AO depth and estimate"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("AO fullscreen"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("AO estimate and denoise"),
        source: wgpu::ShaderSource::Wgsl(include_str!("ao.wgsl").into()),
    });
    let fullscreen = |entry: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_ao"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    AoPipelines {
        texture_mask,
        depth_mesh,
        depth_constant_mesh,
        estimate: fullscreen("fs_ao_estimate"),
        denoise: fullscreen("fs_ao_blur"),
        upsample: fullscreen("fs_ao_upsample"),
        layout,
        sampler: device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("AO denoise filtering"),
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }),
        frame_buffer: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("AO frame"),
            size: 176,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
    }
}

/// Group 0 of the mesh pipelines: the frame uniform and the lighting maps.
fn frame_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    frame_buffer: &wgpu::Buffer,
    environment: &wgpu::TextureView,
    dfg_map: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("frame"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(environment),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(dfg_map),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// Group 3's resources for every surface and screen pass: texture pixels,
/// the opaque scene and its sampler, the composite, AO, the emission and the
/// glow. The gradient output composite binds these and its own.
pub(crate) fn scene_layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    vec![
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
}

impl DeviceState {
    /// Bind the environment this view's rig lights with, prefiltering an
    /// analytic environment the first time it appears.
    fn select_environment(&mut self, lighting: &crate::ResolvedLighting) {
        let crate::EnvironmentSource::Analytic(analytic) = &lighting.environment_source else {
            self.frame_bind_group = self.room_frame.clone();
            return;
        };
        if self
            .analytic_frame
            .as_ref()
            .is_none_or(|(kept, _)| kept != analytic)
        {
            let environment =
                crate::lighting::analytic_environment(&self.device, &self.queue, analytic);
            let group = frame_group(
                &self.device,
                &self.frame_layout,
                &self.frame_buffer,
                &environment,
                &self.dfg_map,
                &self.lighting_sampler,
            );
            self.analytic_frame = Some((analytic.clone(), group));
        }
        self.frame_bind_group = self
            .analytic_frame
            .as_ref()
            .expect("analytic environment kept")
            .1
            .clone();
    }

    async fn new(
        power: wgpu::PowerPreference,
        lost: &Arc<AtomicBool>,
        uncaptured: &Arc<Mutex<Option<String>>>,
    ) -> Result<Self, RenderError> {
        let adapter = request_adapter(power).await?;
        // Software WebGPU changes exact 5K quantization under this specialization.
        // Use the adapter's fallback classification, never a vendor-name heuristic.
        let specialize_anisotropy_sheen =
            cfg!(target_arch = "wasm32") && adapter.get_info().device_type != wgpu::DeviceType::Cpu;
        // 32-bit ARM Linux only: lavapipe from mesa 23 onwards dies inside the
        // driver during command replay, which no `Result` can carry. Refuse
        // before a device exists, unless the consumer opted out.
        #[cfg(all(target_arch = "arm", target_os = "linux"))]
        {
            let info = adapter.get_info();
            if let Some(message) =
                crate::driver::unsupported_lavapipe(&info.name, &info.driver, &info.driver_info)
            {
                if crate::driver::opt_out_active(
                    std::env::var_os(crate::driver::OPT_OUT_VARIABLE).as_deref(),
                ) {
                    static BYPASSED: std::sync::Once = std::sync::Once::new();
                    BYPASSED.call_once(|| {
                        eprintln!(
                            "nanoraster: {} bypasses the driver guard; this render may take the process down. {message}",
                            crate::driver::OPT_OUT_VARIABLE
                        );
                    });
                } else {
                    return Err(RenderError::DriverUnsupported(message));
                }
            }
        }
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("render-core"),
                required_limits: wgpu::Limits {
                    max_texture_dimension_2d: adapter
                        .limits()
                        .max_texture_dimension_2d
                        .min(crate::options::MAX_DIMENSION),
                    max_buffer_size: adapter.limits().max_buffer_size.min(256 * 1024 * 1024),
                    ..Default::default()
                },
                #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                required_features: profile::features(&adapter),
                ..Default::default()
            })
            .await
            .map_err(request_device_error)?;

        device.set_device_lost_callback({
            let lost = lost.clone();
            let captured = uncaptured.clone();
            move |reason, message| note_device_lost(&lost, &captured, reason, &message)
        });
        // Without a handler, native wgpu panics on uncaptured validation errors
        // and browsers only log them; storing the first message gives every
        // consumer the same deterministic `gpu:` failure instead.
        device.on_uncaptured_error(Arc::new({
            let slot = uncaptured.clone();
            move |error: wgpu::Error| {
                let mut slot = slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                slot.get_or_insert_with(|| error.to_string());
            }
        }));

        let pass_local_usage = pass_local_attachment_usage(&device).await;

        let shader = render_shader(&device, include_str!("mesh_color.wgsl"));

        // Matrices are overwritten by every view before a draw; zero-fill so
        // the buffer is never uninitialised.
        let frame_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frame"),
            contents: bytemuck::cast_slice(&[0f32; FRAME_FLOATS]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let [studio_map, dfg_map] = crate::lighting::textures(&device, &queue);
        let lighting_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("studio filtering"),
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let room_frame = frame_group(
            &device,
            &frame_layout,
            &frame_buffer,
            &studio_map,
            &dfg_map,
            &lighting_sampler,
        );

        let prim_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("prim"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("object"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let uniform_group = |layout: &wgpu::BindGroupLayout, label, data: &[f32]| {
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(data),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            })
        };
        let default_material = uniform_group(
            &prim_layout,
            "default material",
            &Material::default().uniform(),
        );
        let identity_object = uniform_group(
            &object_layout,
            "identity object",
            &Mat4::IDENTITY.to_cols_array().repeat(2),
        );

        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material maps and transmission"),
            entries: &scene_layout_entries(),
        });
        let scene_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("screen refraction"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let empty_scene = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("empty scene"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let empty_ao = device
            .create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: Some("unoccluded AO"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255, 255, 255, 255],
            )
            .create_view(&wgpu::TextureViewDescriptor::default());

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("render-core"),
            bind_group_layouts: &[
                Some(&frame_layout),
                Some(&prim_layout),
                Some(&object_layout),
                Some(&scene_layout),
            ],
            immediate_size: 0,
        });

        let (implicit_layout, implicit_pipeline_layout) =
            crate::implicit::layouts(&device, &frame_layout, &object_layout);

        Ok(Self {
            specialize_anisotropy_sheen,
            device,
            queue,
            pass_local_usage,
            shader,
            emission_shader: None,
            frame_buffer,
            frame_bind_group: room_frame.clone(),
            frame_layout,
            dfg_map,
            lighting_sampler,
            room_frame,
            analytic_frame: None,
            prim_layout,
            scene_layout,
            scene_sampler,
            empty_scene,
            empty_ao,
            default_material,
            identity_object,
            object_layout,
            pipeline_layout,
            pipelines: Vec::new(),
            ao_pipelines: None,
            implicit_pipelines: Vec::new(),
            implicit_layout,
            implicit_pipeline_layout,
            bloom_pipelines: None,
            scene_output: None,
            ground_baker: None,
            targets: None,
        })
    }
}

impl Renderer {
    pub async fn new(power: wgpu::PowerPreference) -> Result<Self, RenderError> {
        let lost = Arc::new(AtomicBool::new(false));
        let uncaptured = Arc::new(Mutex::new(None));
        let state = DeviceState::new(power, &lost, &uncaptured).await?;
        Ok(Self {
            #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
            profile: Default::default(),
            state,
            lost,
            uncaptured,
            power,
            generation: 0,
            counters: Counters {
                device_requests: 1,
                ..Counters::default()
            },
        })
    }

    /// Destroys the GPU device now instead of waiting for GC/drop. Later plan
    /// calls fail with a `gpu:` error; bindings gate disposed handles above
    /// this layer.
    #[cfg(test)]
    pub(crate) fn device_and_queue(&self) -> (&wgpu::Device, &wgpu::Queue) {
        (&self.state.device, &self.state.queue)
    }

    pub fn destroy(&self) {
        self.state.device.destroy();
    }

    /// Drain native, opt-in benchmark diagnostics. Absent from published builds.
    #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
    pub fn take_profile(&self) -> Vec<serde_json::Value> {
        self.profile.take()
    }

    pub(crate) fn counters(&self) -> Counters {
        self.counters
    }

    /// Drop retained render targets larger than [`MAX_RETAINED_TARGET_PIXELS`].
    /// Re-allocating them costs milliseconds, so the shared one-shot renderer
    /// calls this after every render rather than holding a 4096² target set
    /// (hundreds of MB) for the rest of the process.
    pub fn trim_targets(&mut self) {
        let oversized = self.state.targets.as_ref().is_some_and(|targets| {
            u64::from(targets.width) * u64::from(targets.height) > MAX_RETAINED_TARGET_PIXELS
        });
        if oversized {
            #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
            if self
                .state
                .device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY)
            {
                self.profile.borrow_mut().push(serde_json::json!({"event":"trim", "retired": self.state.targets.as_ref().map(profile::ledger)}));
            }
            self.state.targets = None;
        }
    }

    /// Device loss is recovered transparently at the next plan entry: rebuild
    /// every device-scoped resource and bump the generation so scene buffers
    /// uploaded under the old device re-upload lazily.
    pub(crate) async fn recover_if_lost(&mut self) -> Result<(), RenderError> {
        if !self.lost.swap(false, Ordering::Acquire) {
            return Ok(());
        }
        // The replacement device must not inherit the retired device's error.
        let _ = self.take_uncaptured();
        self.state = DeviceState::new(self.power, &self.lost, &self.uncaptured).await?;
        self.generation += 1;
        self.counters.device_requests += 1;
        Ok(())
    }

    fn take_uncaptured(&self) -> Result<(), RenderError> {
        let mut slot = self
            .uncaptured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match slot.take() {
            Some(message) => Err(RenderError::Gpu(message)),
            None => Ok(()),
        }
    }

    /// Parse-and-upload seam: uploads (or re-uploads after device loss) the
    /// scene's GPU buffers, returning the buffers bound to this device.
    pub(crate) fn ensure_uploaded<'scene>(
        &mut self,
        scene: &'scene mut Scene,
    ) -> Result<&'scene SceneBuffers, RenderError> {
        let stale =
            !matches!(&scene.buffers, Some((generation, _)) if *generation == self.generation);
        if stale {
            let buffers = self.upload_scene(&scene.parsed);
            self.take_uncaptured()?;
            scene.buffers = Some((self.generation, buffers));
        }
        Ok(&scene
            .buffers
            .as_ref()
            .expect("scene buffers just ensured")
            .1)
    }

    fn upload_scene(&mut self, scene: &glb::Scene) -> SceneBuffers {
        self.counters.scene_uploads += 1;
        let device = &self.state.device;
        // Each source mesh is uploaded once. Lines are de-indexed into segment
        // endpoint pairs for the fat-line quad expansion.
        let make_bind_group = |material: &Material| {
            let data = material.uniform();
            // The bind group keeps the uniform buffer alive; the handle can drop.
            let material_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("material"),
                contents: bytemuck::cast_slice(&data),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("prim"),
                layout: &self.state.prim_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: material_buffer.as_entire_binding(),
                }],
            })
        };
        let gpu_assets = scene
            .meshes
            .iter()
            .map(|mesh| {
                let mut surfaces = Vec::new();
                let mut lines = Vec::new();
                for primitive in &mesh.primitives {
                    let bind_group = match &scene.implicit {
                        Some(surface) => surface.bind_group(
                            device,
                            &self.state.queue,
                            &self.state.implicit_layout,
                        ),
                        None => make_bind_group(&primitive.material),
                    };
                    if primitive.mode == MODE_TRIANGLES {
                        let attributes = if primitive.surface_attributes.is_empty() {
                            let mut values = vec![[0.0; 16]; 1];
                            for value in &mut values {
                                value[12..].fill(1.0);
                            }
                            std::borrow::Cow::Owned(values)
                        } else {
                            std::borrow::Cow::Borrowed(&primitive.surface_attributes)
                        };
                        let center = if primitive.material.transparent() {
                            primitive
                                .positions
                                .as_chunks::<3>()
                                .0
                                .iter()
                                .map(|point| Vec3::from_array(*point))
                                .sum::<Vec3>()
                                / (primitive.positions.len() / 3).max(1) as f32
                        } else {
                            Vec3::ZERO
                        };
                        surfaces.push(GpuMesh {
                            source_primitive_index: primitive.source_index,
                            constant_attributes: primitive.surface_attributes.is_empty(),
                            transparent: primitive.material.transparent(),
                            transmission: primitive.material.transmission[0] > 0.0,
                            alpha_blend: primitive.material.alpha_mode == 2.0,
                            emission_peak: primitive.material.emission_peak(),
                            center,
                            surface_attributes: device.create_buffer_init(
                                &wgpu::util::BufferInitDescriptor {
                                    label: Some("surface attributes"),
                                    contents: bytemuck::cast_slice(attributes.as_ref()),
                                    usage: wgpu::BufferUsages::VERTEX,
                                },
                            ),
                            positions: device.create_buffer_init(
                                &wgpu::util::BufferInitDescriptor {
                                    label: Some("positions"),
                                    contents: bytemuck::cast_slice(&primitive.positions),
                                    usage: wgpu::BufferUsages::VERTEX,
                                },
                            ),
                            normals: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("normals"),
                                contents: bytemuck::cast_slice(&primitive.normals),
                                usage: wgpu::BufferUsages::VERTEX,
                            }),
                            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("indices"),
                                contents: bytemuck::cast_slice(&primitive.indices),
                                usage: wgpu::BufferUsages::INDEX,
                            }),
                            index_count: primitive.indices.len() as u32,
                            bind_group,
                            implicit: scene.implicit.is_some(),
                        });
                        continue;
                    }
                    let segments: Vec<f32> = primitive
                        .indices
                        .iter()
                        .flat_map(|&index| {
                            let base = index as usize * 3;
                            primitive.positions[base..base + 3].iter().copied()
                        })
                        .collect();
                    lines.push(GpuLines {
                        source_primitive_index: primitive.source_index,
                        segments: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("segments"),
                            contents: bytemuck::cast_slice(&segments),
                            usage: wgpu::BufferUsages::VERTEX,
                        }),
                        segment_count: (primitive.indices.len() / 2) as u32,
                        bind_group,
                    });
                }
                GpuMeshAsset {
                    source_mesh_index: mesh.source_index,
                    surfaces,
                    lines,
                }
            })
            .collect();

        let gpu_instances = scene
            .instances
            .iter()
            .map(|instance| {
                let mut data = [0.0f32; 32];
                data[..16].copy_from_slice(&instance.model.to_cols_array());
                data[16..].copy_from_slice(&instance.normal_matrix.to_cols_array());
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("object"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                GpuInstance {
                    model: instance.model,
                    source_node_index: instance.source_node_index,
                    mesh_index: instance.mesh_index,
                    bind_group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("object"),
                        layout: &self.state.object_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: buffer.as_entire_binding(),
                        }],
                    }),
                }
            })
            .collect();

        let mut features = scene.meshes.iter().flat_map(|mesh| &mesh.primitives).fold(
            ShaderFeatures {
                // Native Metal feature specialization needs independent exact-output
                // qualification. Keep its general shader; specialize browser WebGPU.
                clearcoat: cfg!(not(target_arch = "wasm32")),
                anisotropy_sheen: !self.state.specialize_anisotropy_sheen,
                // Browser WebGPU, software adapters included: SwiftShader runs
                // an absent layer's branch on every fragment, and removing it
                // keeps the bytes (`physical-group-specialization`).
                transmission: cfg!(not(target_arch = "wasm32")),
                iridescence: cfg!(not(target_arch = "wasm32")),
                ..ShaderFeatures::default()
            },
            |mut features, primitive| {
                let material = &primitive.material;
                features.clearcoat |= material.coat[0] != 0.0;
                features.transmission |= material.transmission[0] != 0.0;
                features.iridescence |= material.iridescence[0] != 0.0;
                features.anisotropy_sheen |= material.anisotropy[0] != 0.0
                    // Active iridescence also retains the general expression tree:
                    // removing its neighboring layers changes exact film output.
                    || material.iridescence[0] != 0.0
                    || material.sheen[..3].iter().any(|value| *value != 0.0);
                for (index, slot) in material.textures.iter().enumerate() {
                    features.texture_mask |= u32::from(slot.present()) << index;
                }
                features
            },
        );
        // Firefox's Metal backend matches the general shader with both groups
        // specialized or neither, but not with clearcoat alone restored. Keep
        // the two groups together whenever clearcoat is active.
        features.anisotropy_sheen |= features.clearcoat;
        SceneBuffers {
            features,
            emitters: crate::emitter_lights::patches(scene),
            implicit: scene.implicit.clone(),
            gpu_assets,
            gpu_instances,
            texture_pixels: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("texture mip pixels"),
                contents: bytemuck::cast_slice(&scene.texture_pixels),
                usage: wgpu::BufferUsages::STORAGE,
            }),
        }
    }

    pub(crate) fn prepare_presentation(
        &mut self,
        scene: &glb::Scene,
        options: &RenderOptions,
    ) -> Result<PresentationBuffers, RenderError> {
        self.counters.presentation_builds += 1;
        // An implicit surface's box is no solid to cut: its cap comes from
        // the field, in the implicit cap pipeline.
        let geometry = if scene.implicit.is_some() {
            crate::section::CapGeometry::default()
        } else {
            crate::section::build(scene, options)?
        };
        let device = &self.state.device;
        let cap = (!geometry.indices.is_empty()).then(|| GpuCap {
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("section cap vertices"),
                contents: bytemuck::cast_slice(&geometry.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("section cap indices"),
                contents: bytemuck::cast_slice(&geometry.indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            index_count: geometry.indices.len() as u32,
        });
        let stroke = |label: &str, segments: &[f32], color: [f32; 4]| {
            (!segments.is_empty()).then(|| {
                let material = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::cast_slice(
                        &Material {
                            base_color: color,
                            ..Material::default()
                        }
                        .uniform(),
                    ),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                GpuStroke {
                    segments: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some(label),
                        contents: bytemuck::cast_slice(segments),
                        usage: wgpu::BufferUsages::VERTEX,
                    }),
                    count: (segments.len() / 6) as u32,
                    material: device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some(label),
                        layout: &self.state.prim_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: material.as_entire_binding(),
                        }],
                    }),
                }
            })
        };
        let boundary = stroke(
            "section boundaries",
            &geometry.boundaries,
            [0.0, 0.0, 0.0, 1.0],
        );
        let open_chains = stroke(
            "section open chains",
            &geometry.open_chains,
            crate::section::srgb_hex(crate::section::OPEN_CHAIN_SRGB),
        );
        let identity_object = (boundary.is_some() || open_chains.is_some()).then(|| {
            let identity = [
                Mat4::IDENTITY.to_cols_array(),
                Mat4::IDENTITY.to_cols_array(),
            ]
            .concat();
            let object = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("section boundary object"),
                contents: bytemuck::cast_slice(&identity),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("section boundary object"),
                layout: &self.state.object_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: object.as_entire_binding(),
                }],
            })
        });
        Ok(PresentationBuffers {
            cap,
            boundary,
            open_chains,
            identity_object,
            sections: geometry.sources,
            ground: crate::ground::GroundPlan::new(scene, [options]),
        })
    }

    /// Index of the pipeline pair for this stroke width, creating and caching
    /// it on first sight.
    fn ensure_pipelines(
        &mut self,
        line_width_px: f32,
        wireframe: bool,
        features: ShaderFeatures,
        emission: EmissionPasses,
    ) -> usize {
        let key = u64::from(line_width_px.to_bits() << 1 | u32::from(wireframe))
            | (u64::from(features.texture_mask) << 32)
            // The texture mask uses bits 32..49 (17 material map slots).
            | (u64::from(features.clearcoat) << 49)
            | (u64::from(features.anisotropy_sheen) << 50)
            | (u64::from(emission.target) << 51)
            | (u64::from(emission.glow) << 52)
            | (u64::from(emission.lift) << 53)
            | (u64::from(features.ground_occlusion) << 54)
            | (u64::from(features.transmission) << 55)
            | (u64::from(features.iridescence) << 56);
        if let Some(index) = self
            .state
            .pipelines
            .iter()
            .position(|(cached, _)| *cached == key)
        {
            return index;
        }
        if self.state.pipelines.len() >= MAX_CACHED_PIPELINE_PAIRS {
            // Oldest-first eviction; in-flight passes keep their pipelines
            // alive internally.
            self.state.pipelines.remove(0);
        }
        self.counters.pipeline_sets += 1;
        let state = &mut self.state;
        let mesh = if emission.target {
            &*state.emission_shader.get_or_insert_with(|| {
                render_shader(&state.device, include_str!("mesh_emission.wgsl"))
            })
        } else {
            &state.shader
        };
        let pair = create_pipeline_pair(
            &state.device,
            PipelineShaders {
                common: &state.shader,
                mesh,
            },
            &state.pipeline_layout,
            line_width_px,
            wireframe,
            features,
            emission,
        );
        self.state.pipelines.push((key, pair));
        self.state.pipelines.len() - 1
    }

    /// The pipelines of one implicit surface, compiled before its first view
    /// and kept while its source and parameter values repeat.
    ///
    /// The caller's WGSL is checked here, before any pass of the plan is
    /// recorded: a source that does not compile, or a parameter that names no
    /// constant, is the caller's own mistake and comes back as `shader:` with
    /// the renderer untouched, never as a `gpu:` failure in the middle of a
    /// frame. Native wgpu validates inside the create calls; a browser reports
    /// later, so the wasm build waits on an error scope around them.
    pub(crate) async fn prepare_implicit(
        &mut self,
        surface: &crate::implicit::ImplicitSurface,
    ) -> Result<(), RenderError> {
        const MAX_CACHED_IMPLICIT_PIPELINES: usize = 8;
        if self
            .state
            .implicit_pipelines
            .iter()
            .any(|(key, _)| *key == surface.pipeline_key)
        {
            return Ok(());
        }
        // An earlier GPU error belongs to whoever caused it, not to this source.
        self.take_uncaptured()?;
        self.counters.pipeline_sets += 1;
        let state = &self.state;
        #[cfg(target_arch = "wasm32")]
        let scope = state.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipelines = crate::implicit::ImplicitPipelines::new(
            &state.device,
            &state.implicit_pipeline_layout,
            surface,
            &IMPLICIT_TARGETS,
        );
        #[cfg(target_arch = "wasm32")]
        if let Some(error) = scope.pop().await {
            return Err(RenderError::Shader(format!("implicit.wgsl: {error}")));
        }
        if let Err(RenderError::Gpu(message)) = self.take_uncaptured() {
            return Err(RenderError::Shader(format!("implicit.wgsl: {message}")));
        }
        let state = &mut self.state;
        if state.implicit_pipelines.len() >= MAX_CACHED_IMPLICIT_PIPELINES {
            state.implicit_pipelines.remove(0);
        }
        state
            .implicit_pipelines
            .push((surface.pipeline_key, pipelines));
        Ok(())
    }

    /// The prepared pipelines of `surface`, with its cap pipeline when the
    /// view clips surfaces.
    fn implicit_pipelines_for(
        &mut self,
        surface: &crate::implicit::ImplicitSurface,
        cap: bool,
    ) -> usize {
        let state = &mut self.state;
        let index = state
            .implicit_pipelines
            .iter()
            .position(|(key, _)| *key == surface.pipeline_key)
            .expect("run_plan prepares an implicit surface's pipelines before its views");
        if cap {
            state.implicit_pipelines[index].1.ensure_cap(
                &state.device,
                &state.implicit_pipeline_layout,
                &IMPLICIT_TARGETS,
            );
        }
        index
    }

    /// Trace the ground caster of `scene`'s implicit `surface` for `views`
    /// (`ground_trace.rs`), or `None` when no view draws a ground with
    /// surfaces, the box has no footprint, or no vertical ray finds the surface.
    /// `prepare_implicit` has compiled the surface's pipelines.
    pub(crate) async fn trace_field_ground(
        &mut self,
        surface: &crate::implicit::ImplicitSurface,
        scene: &glb::Scene,
        views: &[&RenderOptions],
    ) -> Result<Option<crate::ground::Caster>, RenderError> {
        let Some(grid) = views
            .iter()
            .find(|options| options.surfaces && options.ground.is_some())
            .and_then(|options| options.ground.as_ref())
            .and_then(|ground| {
                crate::ground_trace::Grid::of(scene, crate::ground::Basis::of(ground))
            })
        else {
            return Ok(None);
        };
        // `Grid::of` found the surface's one instance and its box.
        let instance = &scene.instances[0];
        let primitive = &scene.meshes[instance.mesh_index].primitives[0];
        self.take_uncaptured()?;
        let index = self.implicit_pipelines_for(surface, false);
        let state = &mut self.state;
        state.implicit_pipelines[index]
            .1
            .ensure_ground(&state.device, &state.implicit_pipeline_layout);
        let state = &self.state;
        let device = &state.device;
        let pipeline = state.implicit_pipelines[index]
            .1
            .ground
            .as_ref()
            .expect("ground pipeline ensured");
        let implicit = surface.bind_group(device, &state.queue, &state.implicit_layout);
        let mut object = [0.0f32; 32];
        object[..16].copy_from_slice(&instance.model.to_cols_array());
        object[16..].copy_from_slice(&instance.normal_matrix.to_cols_array());
        let object = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground trace object"),
            contents: bytemuck::cast_slice(&object),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let object = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ground trace object"),
            layout: &state.object_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: object.as_entire_binding(),
            }],
        });
        let positions = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground trace box"),
            contents: bytemuck::cast_slice(&primitive.positions),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground trace box indices"),
            contents: bytemuck::cast_slice(&primitive.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let side = crate::ground_trace::RESOLUTION;
        let extent = wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        };
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ground trace readback"),
            size: 2 * u64::from(crate::ground_trace::ROW_BYTES) * u64::from(side),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut submission = None;
        // Destroyed once read back, whatever the outcome, as the plan's own
        // targets and readbacks are: a reused browser device would otherwise
        // hold them until garbage collection.
        let mut targets = Vec::with_capacity(2);
        // One submission a pass: both share the frame buffer, written between.
        for (pass_index, downward) in [true, false].into_iter().enumerate() {
            let (view, view_projection) = grid.camera(downward);
            let mut frame = [0f32; FRAME_FLOATS];
            frame[..16].copy_from_slice(&view_projection.to_cols_array());
            frame[16..32].copy_from_slice(&view.to_cols_array());
            frame[32..36].copy_from_slice(&[side as f32, side as f32, 1.0, 0.0]);
            // No section plane, surfaces unclipped, orthographic rays.
            frame[FRAME_SECTION_TAIL + 3] = f32::from_bits(1);
            state
                .queue
                .write_buffer(&state.frame_buffer, 0, bytemuck::cast_slice(&frame));
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ground trace"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: crate::ground_trace::FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ground trace"),
            });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ground trace"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &state.room_frame, &[]);
                pass.set_bind_group(1, &implicit, &[]);
                pass.set_bind_group(2, &object, &[]);
                pass.set_vertex_buffer(0, positions.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..primitive.indices.len() as u32, 0, 0..1);
            }
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: pass_index as u64
                            * u64::from(crate::ground_trace::ROW_BYTES)
                            * u64::from(side),
                        bytes_per_row: Some(crate::ground_trace::ROW_BYTES),
                        rows_per_image: Some(side),
                    },
                },
                extent,
            );
            submission = Some(state.queue.submit(Some(encoder.finish())));
            targets.push(target);
        }
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let (sender, mut receiver) = futures_channel::oneshot::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        let hits = async {
            #[cfg(not(target_arch = "wasm32"))]
            state
                .device
                .poll(wgpu::PollType::Wait {
                    submission_index: submission,
                    timeout: None,
                })
                .map_err(poll_error)?;
            #[cfg(not(target_arch = "wasm32"))]
            self.mapped(receiver.try_recv().ok().flatten())?;
            #[cfg(target_arch = "wasm32")]
            let _ = submission;
            #[cfg(target_arch = "wasm32")]
            self.mapped(receiver.await.ok())?;
            let data = readback
                .slice(..)
                .get_mapped_range()
                .map_err(mapped_range_error)?;
            Ok::<Vec<[f32; 4]>, RenderError>(bytemuck::pod_collect_to_vec(&data))
        }
        .await;
        for target in targets {
            target.destroy();
        }
        readback.destroy();
        let hits = hits?;
        self.take_uncaptured()?;
        let cells = (side * side) as usize;
        Ok(grid.caster(&hits[..cells], &hits[cells..]))
    }

    fn ensure_ao_pipelines(&mut self, texture_mask: u32) {
        if self
            .state
            .ao_pipelines
            .as_ref()
            .is_some_and(|pipelines| pipelines.texture_mask == texture_mask)
        {
            return;
        }
        self.counters.pipeline_sets += 1;
        self.state.ao_pipelines = Some(create_ao_pipelines(
            &self.state.device,
            &self.state.shader,
            &self.state.pipeline_layout,
            texture_mask,
        ));
    }

    /// Keep the last-used target set; recreate on size change (R15 mixed-size
    /// plans cycle it within one job).
    fn ensure_targets(
        &mut self,
        width: u32,
        height: u32,
        transmission: bool,
        ao_scale: Option<f32>,
        transparency: bool,
        emission: EmissionPasses,
    ) {
        let ao_extent = ao_scale.map(|scale| crate::ao_extent(width, height, scale));
        if let Some(targets) = &mut self.state.targets
            && targets.width == width
            && targets.height == height
            && targets.transmission == transmission
            && targets.ao.as_ref().map(|ao| ao.extent) == ao_extent
        {
            if targets.composite_view.is_some() != transparency {
                if let Some(old) = targets.composite_view.take() {
                    old.texture().destroy();
                }
                targets.composite_view =
                    transparency.then(|| composite_target(&self.state.device, targets.extent));
            }
            if targets.emission_view.is_some() != emission.target {
                if let Some(old) = targets.emission_view.take() {
                    old.texture().destroy();
                }
                targets.emission_view = emission
                    .target
                    .then(|| emission_target(&self.state.device, targets.extent));
            }
            if targets.bloom.is_some() != emission.glow {
                if let Some(old) = targets.bloom.take() {
                    for view in old.views() {
                        view.texture().destroy();
                    }
                }
                targets.bloom = emission
                    .glow
                    .then(|| crate::bloom::BloomTargets::new(&self.state.device, width, height));
            }
            return;
        }
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        let retired = self.state.targets.as_ref().map(profile::ledger);
        self.counters.target_allocations += 1;
        let device = &self.state.device;
        // Render targets: single-sample HDR surfaces and depth, the display
        // image FXAA reads, and the sRGB output.
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let display_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("display HDR"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let ao_targets = ao_extent.map(|(ao_width, ao_height)| {
            // GTAONode estimates (and Tau denoises) at `resolutionScale` of the
            // drawing buffer, rounded per axis; the viewer's scale is 0.5.
            let texture = |label, format, usage, scaled: bool| {
                let mut size = extent;
                if scaled {
                    size.width = ao_width;
                    size.height = ao_height;
                }
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default())
            };
            AoTargets {
                extent: (ao_width, ao_height),
                depth_view: texture(
                    "AO view depth",
                    wgpu::TextureFormat::R32Float,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    false,
                ),
                normal_view: texture(
                    "AO view normal",
                    AO_NORMAL_FORMAT,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    false,
                ),
                test_depth_view: texture(
                    "AO depth test",
                    DEPTH_FORMAT,
                    self.state.pass_local_usage,
                    false,
                ),
                estimate_view: texture(
                    "AO estimate",
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    true,
                ),
                blur_view: texture(
                    "AO denoise",
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    true,
                ),
                full_view: texture(
                    "AO visibility",
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    false,
                ),
            }
        });
        let resolve_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("resolve"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        let mip_count = if transmission {
            width.max(height).ilog2() + 1
        } else {
            1
        };
        let opaque_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("opaque HDR mip pyramid"),
            size: extent,
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            // Copied to the composite target when transparent surfaces draw.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let opaque_levels: Vec<_> = (0..mip_count)
            .map(|level| {
                opaque_texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let opaque_view = opaque_levels[0].clone();
        let opaque_mips = opaque_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let composite_view = transparency.then(|| composite_target(device, extent));

        // Start with one readback. Overlapping views acquire another on demand.
        let unpadded_bytes_per_row = width * 4;
        let padded_bytes_per_row = unpadded_bytes_per_row
            .div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        // Native renderers cross threads, so this is an `Arc`; wasm handles are
        // not `Send`, which is harmless on the single-threaded browser.
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let readback = vec![Arc::new(Readback::new(
            device,
            u64::from(padded_bytes_per_row) * u64::from(height),
        ))];

        self.state.targets = Some(SizedTargets {
            width,
            height,
            extent,
            display_view: display_texture.create_view(&wgpu::TextureViewDescriptor::default()),
            opaque_view,
            opaque_mips,
            opaque_levels,
            transmission,
            ao: ao_targets,
            composite_view,
            emission_view: emission.target.then(|| emission_target(device, extent)),
            bloom: emission
                .glow
                .then(|| crate::bloom::BloomTargets::new(device, width, height)),
            depth_view: depth_texture.create_view(&wgpu::TextureViewDescriptor::default()),
            resolve_view: resolve_texture.create_view(&wgpu::TextureViewDescriptor::default()),
            resolve_texture,
            readback,
            unpadded_bytes_per_row,
            padded_bytes_per_row,
        });
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        if self
            .state
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            let acquired = profile::ledger(self.state.targets.as_ref().expect("targets"));
            self.profile.borrow_mut().push(serde_json::json!({"event":"target-turnover", "retired":retired,
                "acquired":acquired, "overlapBytes":retired.as_ref().and_then(|v| v["targetBytes"].as_u64()).unwrap_or(0)
                    + acquired["targetBytes"].as_u64().unwrap()}));
        }
    }

    /// Submit one view's render pass and readback copy without waiting for it.
    /// The frame-uniform write and the submission ride the queue timeline in
    /// call order, so a single uniform buffer stays correct while views
    /// pipeline.
    fn begin_view(
        &mut self,
        scene: &SceneBuffers,
        presentation: &PresentationBuffers,
        entry: &PlanEntry,
    ) -> Result<InFlightView, RenderError> {
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        let started = std::time::Instant::now();
        let options = &entry.options;
        let camera = entry.prepared.camera;
        let mut opaque = Vec::new();
        let mut transparent = Vec::new();
        if options.surfaces {
            for instance in &scene.gpu_instances {
                let asset = &scene.gpu_assets[instance.mesh_index];
                for mesh in &asset.surfaces {
                    if !primitive_selected(
                        options,
                        instance.source_node_index,
                        asset.source_mesh_index,
                        mesh.source_primitive_index,
                    ) {
                        continue;
                    }
                    if mesh.transparent {
                        let depth = camera
                            .view
                            .transform_point3(instance.model.transform_point3(mesh.center))
                            .z;
                        transparent.push((depth, instance, mesh));
                    } else {
                        opaque.push((instance, mesh));
                    }
                }
            }
        }
        transparent.sort_by(|left, right| left.0.total_cmp(&right.0));
        // AO only darkens opaque surfaces; without any it would allocate and
        // run every AO pass to produce identity visibility.
        let ao_active = !opaque.is_empty() && options.ao.is_some_and(|ao| ao.intensity > 0.0);
        let has_transparency = !transparent.is_empty();
        let has_transmission = transparent.iter().any(|(_, _, mesh)| mesh.transmission);
        // The viewer adds its emission target and glow only while a visible
        // material is a light source, so other scenes keep their passes. A
        // material that emits nothing is never one, even at threshold 0.
        let emission = EmissionPasses::new(
            opaque
                .iter()
                .map(|(_, mesh)| mesh)
                .chain(transparent.iter().map(|(_, _, mesh)| mesh))
                .any(|mesh| {
                    mesh.emission_peak > 0.0 && mesh.emission_peak >= options.emitter_threshold
                }),
            ao_active,
            options.bloom.is_some(),
        );
        validate_target_extent(options.width, options.height, &self.state.device.limits())?;
        self.ensure_targets(
            options.width,
            options.height,
            has_transmission,
            options
                .ao
                .filter(|_| ao_active)
                .map(|ao| ao.resolution_scale),
            has_transparency,
            emission,
        );
        if ao_active {
            self.ensure_ao_pipelines(scene.features.texture_mask);
        }
        if emission.glow && self.state.bloom_pipelines.is_none() {
            self.counters.pipeline_sets += 1;
            self.state.bloom_pipelines = Some(crate::bloom::pipelines(&self.state.device));
        }
        // Bias surfaces only when line geometry actually draws this view:
        // enabled model edges that survive `visiblePrimitives`, or a section
        // boundary (drawn unconditionally). Keying on `options.lines` alone —
        // or on line geometry the selection excludes — would fork the bytes of
        // otherwise identical renders. This mirrors the line pass's own draw
        // condition below; the two must stay in step.
        let wireframe = (options.lines
            && scene.gpu_instances.iter().any(|instance| {
                let asset = &scene.gpu_assets[instance.mesh_index];
                asset.lines.iter().any(|lines| {
                    primitive_selected(
                        options,
                        instance.source_node_index,
                        asset.source_mesh_index,
                        lines.source_primitive_index,
                    )
                })
            }))
            || presentation.boundary.is_some()
            || presentation.open_chains.is_some();
        let derived_lights = options.emitter_lights.map_or_else(Vec::new, |params| {
            crate::emitter_lights::derive(
                scene.emitters.iter().filter(|patch| {
                    options.surfaces
                        && primitive_selected(
                            options,
                            patch.node_index,
                            patch.mesh_index,
                            patch.primitive_index,
                        )
                }),
                options.emitter_threshold,
                params,
                crate::MAX_POSITIONAL_LIGHTS
                    - options
                        .lighting
                        .positional
                        .len()
                        .min(crate::MAX_POSITIONAL_LIGHTS),
            )
        });
        let ground = options
            .ground
            .as_ref()
            .zip(presentation.ground.bake(options));
        let mut features = scene.features;
        features.ground_occlusion = ground.is_some_and(|(ground, _)| ground.occlusion.is_some());
        let ground_uniform = ground.and_then(|(ground, bake)| {
            crate::ground::composite_uniform(
                bake,
                ground,
                &camera,
                camera_projection_kind(&options.camera) == Projection::Orthographic,
                &world_lights(camera, options, &derived_lights),
            )
        });
        if let Some((_, bake)) = ground {
            let state = &mut self.state;
            let baker = state
                .ground_baker
                .get_or_insert_with(|| crate::ground_bake::GroundBaker::new(&state.device));
            let mut encoder =
                state
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ground bake"),
                    });
            if baker.bake(&state.device, &state.queue, &mut encoder, bake) {
                state.queue.submit([encoder.finish()]);
            }
        }
        let pipeline_index =
            self.ensure_pipelines(line_width_px(options), wireframe, features, emission);
        let clips_surfaces = options
            .sections
            .as_ref()
            .is_some_and(|sections| sections.clip_surfaces && !sections.planes.is_empty());
        let implicit_index = scene
            .implicit
            .as_deref()
            .map(|surface| self.implicit_pipelines_for(surface, clips_surfaces));
        self.state.select_environment(&options.lighting);
        let output_flags =
            crate::scene_output::OutputFlags::of(options, emission.glow, ground_uniform.is_some());
        if let Some(flags) = output_flags {
            let state = &mut self.state;
            let output = state.scene_output.get_or_insert_with(|| {
                crate::scene_output::SceneOutput::new(
                    &state.device,
                    [
                        include_str!("shader.wgsl"),
                        include_str!("physical.wgsl"),
                        include_str!("lighting.wgsl"),
                        include_str!("mesh_color.wgsl"),
                        include_str!("scene_output.wgsl"),
                    ]
                    .concat(),
                    [
                        &state.frame_layout,
                        &state.prim_layout,
                        &state.object_layout,
                    ],
                )
            });
            output.pipeline(&state.device, flags, COLOR_FORMAT, HDR_FORMAT, DEPTH_FORMAT);
            if let Some(gradient) = &options.background_gradient {
                state.queue.write_buffer(
                    &output.uniform,
                    0,
                    bytemuck::cast_slice(&crate::scene_output::uniform(
                        gradient,
                        options.width,
                        options.height,
                    )),
                );
            }
            if let Some(data) = &ground_uniform {
                state.queue.write_buffer(
                    &output.uniform,
                    (crate::scene_output::GRADIENT_FLOATS * 4) as u64,
                    bytemuck::cast_slice(data),
                );
            }
        }
        let slot = self
            .state
            .targets
            .as_mut()
            .expect("targets ensured")
            .acquire_readback(&self.state.device);
        let state = &self.state;
        let targets = state.targets.as_ref().expect("targets ensured above");
        let pair = &state.pipelines[pipeline_index].1;
        let implicit_pipelines = implicit_index.map(|index| &state.implicit_pipelines[index].1);
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        let mut probe = profile::Probe::new(
            &state.device,
            || serde_json::json!({"id":entry.id,"allocations":profile::ledger(targets)}),
            started,
        );

        let mut frame_data = frame_uniform(camera, options, &derived_lights);
        if let Some((ground, bake)) = ground
            && let Some(occlusion) = ground.occlusion
        {
            let up = bake.basis.up;
            frame_data[FRAME_GROUND..FRAME_FLOATS].copy_from_slice(&[
                up[0] as f32,
                up[1] as f32,
                up[2] as f32,
                bake.frame.floor as f32,
                (f64::from(occlusion.falloff) * bake.frame.diagonal) as f32,
                occlusion.strength,
                occlusion.upward,
                0.0,
            ]);
        }
        state
            .queue
            .write_buffer(&state.frame_buffer, 0, bytemuck::cast_slice(&frame_data));

        let mut encoder = state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render"),
            });
        // Only the passes after the surfaces read the emission and its glow;
        // the surface passes write the emission target.
        let emission_view = targets.emission_view.as_ref().unwrap_or(&state.empty_scene);
        let glow_view = targets
            .bloom
            .as_ref()
            .map_or(&state.empty_scene, crate::bloom::BloomTargets::glow);
        let scene_bind_group =
            |opaque: &wgpu::TextureView,
             composite: &wgpu::TextureView,
             ao: &wgpu::TextureView,
             post: bool,
             output: Option<&crate::scene_output::SceneOutput>| {
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: scene.texture_pixels.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(opaque),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&state.scene_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(composite),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(ao),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(if ao.texture().width() > 1 {
                            &targets.ao.as_ref().expect("AO").depth_view
                        } else {
                            &state.empty_scene
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(if post {
                            emission_view
                        } else {
                            &state.empty_scene
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(if post {
                            glow_view
                        } else {
                            &state.empty_scene
                        }),
                    },
                ];
                if let Some(output) = output {
                    let (area, contact) = state
                        .ground_baker
                        .as_ref()
                        .map_or((&state.empty_scene, &state.empty_scene), |baker| {
                            baker.textures()
                        });
                    entries.extend([
                        wgpu::BindGroupEntry {
                            binding: 8,
                            resource: output.uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::TextureView(area),
                        },
                        wgpu::BindGroupEntry {
                            binding: 10,
                            resource: wgpu::BindingResource::TextureView(contact),
                        },
                    ]);
                }
                state.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("capture material resources"),
                    layout: output.map_or(&state.scene_layout, |output| &output.layout),
                    entries: &entries,
                })
            };
        let scene_group =
            |opaque: &wgpu::TextureView,
             composite: &wgpu::TextureView,
             ao: &wgpu::TextureView,
             post: bool| { scene_bind_group(opaque, composite, ao, post, None) };
        let empty_resources = scene_group(
            &state.empty_scene,
            &state.empty_scene,
            &state.empty_ao,
            false,
        );
        let transmission_resources = scene_group(
            &targets.opaque_mips,
            &state.empty_scene,
            &state.empty_ao,
            false,
        );
        // Each surface draws once. Transmission samples the retained opaque
        // HDR image; compositing precedes the sole display transform.
        for stage in 0..if has_transparency { 2 } else { 1 } {
            if stage == 1 {
                // Transparent surfaces blend over a copy of the opaque image,
                // which transmission keeps sampling through its mips.
                encoder.copy_texture_to_texture(
                    targets.opaque_view.texture().as_image_copy(),
                    targets
                        .composite_view
                        .as_ref()
                        .expect("transparent target")
                        .texture()
                        .as_image_copy(),
                    targets.extent,
                );
            }
            if stage == 1 && has_transmission {
                for levels in targets.opaque_levels.windows(2) {
                    let resources =
                        scene_group(&levels[0], &state.empty_scene, &state.empty_ao, false);
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("transmission mip"),
                        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                        timestamp_writes: probe.as_mut().map(|p| p.pass("transmission mip")),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &levels[1],
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    pass.set_pipeline(&pair.mip);
                    pass.set_bind_group(0, &state.frame_bind_group, &[]);
                    pass.set_bind_group(1, &state.default_material, &[]);
                    pass.set_bind_group(2, &state.identity_object, &[]);
                    pass.set_bind_group(3, &resources, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
            let surface_ops = wgpu::Operations {
                load: if stage == 0 {
                    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                } else {
                    wgpu::LoadOp::Load
                },
                store: wgpu::StoreOp::Store,
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(if stage == 0 {
                    "opaque HDR"
                } else {
                    "transmission and alpha"
                }),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: if stage == 0 {
                            &targets.opaque_view
                        } else {
                            targets.composite_view.as_ref().expect("transparent target")
                        },
                        depth_slice: None,
                        resolve_target: None,
                        ops: surface_ops,
                    }),
                    targets
                        .emission_view
                        .as_ref()
                        .map(|view| wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: surface_ops,
                        }),
                ][..if emission.target { 2 } else { 1 }],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if stage == 0 {
                            wgpu::LoadOp::Clear(1.0)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                timestamp_writes: probe.as_mut().map(|p| {
                    p.pass(if stage == 0 {
                        "opaque HDR"
                    } else {
                        "transmission and alpha"
                    })
                }),
                #[cfg(not(all(feature = "bench", not(target_arch = "wasm32"))))]
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &state.frame_bind_group, &[]);
            pass.set_bind_group(
                3,
                if stage == 0 {
                    &empty_resources
                } else {
                    &transmission_resources
                },
                &[],
            );
            if stage == 0 {
                for (instance, mesh) in &opaque {
                    pass.set_pipeline(match implicit_pipelines {
                        Some(implicit) if mesh.implicit => &implicit.surface,
                        _ => pair
                            .surfaces
                            .get(&state.device, false, mesh.constant_attributes),
                    });
                    draw_surface(&mut pass, instance, mesh);
                }
                if has_transmission && options.lines {
                    pass.set_pipeline(&pair.surface_line);
                    draw_lines(&mut pass, scene, options);
                }
            } else {
                for (_, instance, mesh) in &transparent {
                    pass.set_pipeline(pair.surfaces.get(
                        &state.device,
                        mesh.alpha_blend,
                        mesh.constant_attributes,
                    ));
                    draw_surface(&mut pass, instance, mesh);
                }
            }
        }
        if let (Some(ao), Some(ao_targets)) = (options.ao, &targets.ao) {
            let pipelines = state
                .ao_pipelines
                .as_ref()
                .expect("AO pipelines ensured above");
            let radius = ao.radius_pixels.unwrap_or_else(|| {
                ((options.width as f32).hypot(options.height as f32) * 0.01).max(4.0)
            });
            let orthographic = camera_projection_kind(&options.camera) == Projection::Orthographic;
            // The viewer converts its pixel radius to world units once, at the
            // camera target: one world radius for every pixel of the frame.
            let world_per_pixel = 2.0 / (camera.projection.y_axis.y * options.height as f32)
                * if orthographic {
                    1.0
                } else {
                    camera.target_depth.abs()
                };
            let world_radius = radius * world_per_pixel;
            let (slices, steps) = crate::gtao_slices_and_steps(ao.samples);
            let mut ao_frame = [0f32; 44];
            ao_frame[..16].copy_from_slice(&camera.projection.to_cols_array());
            ao_frame[16..32].copy_from_slice(&camera.projection.inverse().to_cols_array());
            ao_frame[32..44].copy_from_slice(&[
                options.width as f32,
                options.height as f32,
                world_radius,
                ao.distance_falloff,
                f32::from(orthographic),
                ao.intensity,
                // GTAO falloff end and denoise plane tolerance, as the viewer derives them.
                world_radius * ao.falloff_end_ratio,
                world_radius * ao.denoise_depth_tolerance,
                slices,
                steps,
                ao.falloff_range,
                0.0,
            ]);
            state
                .queue
                .write_buffer(&pipelines.frame_buffer, 0, bytemuck::cast_slice(&ao_frame));
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("AO opaque depth"),
                    #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                    timestamp_writes: probe.as_mut().map(|p| p.pass("AO opaque depth")),
                    color_attachments: &[&ao_targets.depth_view, &ao_targets.normal_view].map(
                        |view| {
                            Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                            })
                        },
                    ),
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &ao_targets.test_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &state.frame_bind_group, &[]);
                pass.set_bind_group(3, &empty_resources, &[]);
                for (instance, mesh) in &opaque {
                    pass.set_pipeline(match implicit_pipelines {
                        Some(implicit) if mesh.implicit => &implicit.ao_depth,
                        _ if mesh.constant_attributes => &pipelines.depth_constant_mesh,
                        _ => &pipelines.depth_mesh,
                    });
                    draw_surface(&mut pass, instance, mesh);
                }
            }
            for (label, output, input, pipeline) in [
                (
                    "AO horizons",
                    &ao_targets.estimate_view,
                    // Read only for its half-resolution dimensions.
                    &ao_targets.blur_view,
                    &pipelines.estimate,
                ),
                (
                    "AO denoise",
                    &ao_targets.blur_view,
                    &ao_targets.estimate_view,
                    &pipelines.denoise,
                ),
                (
                    "AO upsample",
                    &ao_targets.full_view,
                    &ao_targets.blur_view,
                    &pipelines.upsample,
                ),
            ] {
                let resources = state.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &pipelines.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: pipelines.frame_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&ao_targets.depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(input),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(&pipelines.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(&ao_targets.normal_view),
                        },
                    ],
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                    timestamp_writes: probe.as_mut().map(|p| p.pass(label)),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: output,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &resources, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        if let (Some(bloom), Some(bloom_targets), Some(emission_view)) =
            (&options.bloom, &targets.bloom, &targets.emission_view)
        {
            if let (Some(cap), Some(mask)) = (&presentation.cap, &pair.cap_mask) {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("section cap light-source mask"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: emission_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &state.frame_bind_group, &[]);
                pass.set_bind_group(1, &state.default_material, &[]);
                pass.set_bind_group(2, &state.identity_object, &[]);
                pass.set_bind_group(3, &empty_resources, &[]);
                pass.set_pipeline(mask);
                pass.set_vertex_buffer(0, cap.vertices.slice(..));
                pass.set_index_buffer(cap.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..cap.index_count, 0, 0..1);
            }
            crate::bloom::encode(
                &state.device,
                &state.queue,
                &mut encoder,
                state
                    .bloom_pipelines
                    .as_ref()
                    .expect("bloom pipelines ensured above"),
                bloom_targets,
                emission_view,
                bloom,
            );
        }
        let final_resources = scene_group(
            &state.empty_scene,
            if has_transparency {
                targets.composite_view.as_ref().expect("transparent target")
            } else {
                &targets.opaque_view
            },
            targets
                .ao
                .as_ref()
                .map_or(&state.empty_ao, |ao| &ao.full_view),
            true,
        );
        // The viewer's presentation: display-transformed surfaces (and section
        // caps), an opaque backdrop and the glow, FXAA over them, then the
        // analytically covered edges; a translucent background composites
        // last, as the page under a transparent canvas. The opaque image's
        // first level is free once displayed, so it holds the filtered frame
        // the edges draw into.
        let depth_attachment = Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        });
        let filter_resources = scene_group(
            &state.empty_scene,
            &targets.display_view,
            &state.empty_ao,
            false,
        );
        let output_resources = scene_group(
            &state.empty_scene,
            &targets.opaque_view,
            &state.empty_ao,
            true,
        );
        let scene_output = output_flags.map(|flags| {
            let output = state
                .scene_output
                .as_ref()
                .expect("scene output ensured above");
            let group = scene_bind_group(
                &state.empty_scene,
                &targets.opaque_view,
                &state.empty_ao,
                true,
                Some(output),
            );
            // The display transform reads the glow and the ground's bake;
            // its scene image stays bound by `final_resources` alone.
            let backdrop = flags.under.then(|| {
                scene_bind_group(
                    &state.empty_scene,
                    &state.empty_scene,
                    &state.empty_ao,
                    true,
                    Some(output),
                )
            });
            (output.cached(flags), group, backdrop)
        });
        for (label, view, resources) in [
            ("display transform", &targets.display_view, &final_resources),
            (
                "surface FXAA and edges",
                &targets.opaque_view,
                &filter_resources,
            ),
            ("output composite", &targets.resolve_view, &output_resources),
        ] {
            let output = std::ptr::eq(view, &targets.resolve_view);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: if output {
                    None
                } else {
                    depth_attachment.clone()
                },
                #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                timestamp_writes: probe.as_mut().map(|p| p.pass(label)),
                #[cfg(not(all(feature = "bench", not(target_arch = "wasm32"))))]
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &state.frame_bind_group, &[]);
            pass.set_bind_group(3, resources, &[]);
            pass.set_bind_group(1, &state.default_material, &[]);
            pass.set_bind_group(2, &state.identity_object, &[]);
            if output {
                if let Some((pipelines, group, _)) = &scene_output {
                    pass.set_pipeline(&pipelines.output);
                    pass.set_bind_group(3, group, &[]);
                } else {
                    pass.set_pipeline(&pair.output);
                }
                pass.draw(0..3, 0..1);
            } else if std::ptr::eq(view, &targets.display_view) {
                pass.set_pipeline(&pair.screen);
                pass.draw(0..3, 0..1);
                if let Some(cap) = &presentation.cap {
                    pass.set_pipeline(&pair.cap);
                    pass.set_vertex_buffer(0, cap.vertices.slice(..));
                    pass.set_index_buffer(cap.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..cap.index_count, 0, 0..1);
                }
                // An implicit surface's cap is drawn from the field, where
                // a mesh's comes from its cut outline.
                // The cached cap pipeline outlives a clipped view; draw it only
                // in one.
                if let Some(cap) = implicit_pipelines
                    .filter(|_| clips_surfaces)
                    .and_then(|implicit| implicit.cap.as_ref())
                {
                    pass.set_pipeline(cap);
                    for (instance, mesh) in opaque.iter().filter(|(_, mesh)| mesh.implicit) {
                        draw_surface(&mut pass, instance, mesh);
                    }
                    pass.set_bind_group(1, &state.default_material, &[]);
                    pass.set_bind_group(2, &state.identity_object, &[]);
                }
                // An opaque background lies under the surfaces and caps
                // before FXAA, and the glow over them, as the viewer's scene
                // pass and composite draw them; its floor follows the edges.
                if let Some((pipelines, _, Some(group))) = &scene_output {
                    pass.set_bind_group(3, group, &[]);
                    for pipeline in [&pipelines.backdrop, &pipelines.glow].into_iter().flatten() {
                        pass.set_pipeline(pipeline);
                        pass.draw(0..3, 0..1);
                    }
                }
            } else {
                pass.set_pipeline(&pair.fxaa);
                pass.draw(0..3, 0..1);
                if options.lines {
                    pass.set_pipeline(&pair.line);
                    draw_lines(&mut pass, scene, options);
                }
                if let Some(object) = &presentation.identity_object {
                    for stroke in [&presentation.boundary, &presentation.open_chains]
                        .into_iter()
                        .flatten()
                    {
                        pass.set_pipeline(&pair.line);
                        pass.set_bind_group(1, &stroke.material, &[]);
                        pass.set_bind_group(2, object, &[]);
                        pass.set_vertex_buffer(0, stroke.segments.slice(..));
                        pass.draw(0..8, 0..stroke.count);
                    }
                }
                // The viewer's floor and pool are overlay meshes drawn after
                // its edges: over the backdrop, the edges and, depth-tested
                // against the surfaces' biased depth, the part's lowest
                // pixels.
                if let Some((pipelines, _, Some(group))) = &scene_output
                    && let Some(floor) = &pipelines.floor
                {
                    pass.set_bind_group(1, &state.default_material, &[]);
                    pass.set_bind_group(2, &state.identity_object, &[]);
                    pass.set_bind_group(3, group, &[]);
                    for pipeline in floor {
                        pass.set_pipeline(pipeline);
                        pass.draw(0..3, 0..1);
                    }
                }
            }
        }
        let readback = &targets.readback[slot];
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &targets.resolve_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(targets.padded_bytes_per_row),
                    rows_per_image: Some(options.height),
                },
            },
            targets.extent,
        );
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        if let Some(probe) = &probe {
            probe.resolve(&mut encoder);
        }
        let submission = state.queue.submit(Some(encoder.finish()));
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        if let Some(probe) = &mut probe {
            probe.map();
        }

        let (sender, receiver) = futures_channel::oneshot::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });

        let in_flight = InFlightView {
            #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
            probe,
            buffer: readback.clone(),
            receiver,
            submission,
            height: options.height,
            unpadded_bytes_per_row: targets.unpadded_bytes_per_row,
            padded_bytes_per_row: targets.padded_bytes_per_row,
            opaque_background: options.background_gradient.as_ref().map_or(
                clear_color(options).a == 1.0,
                crate::BackgroundGradient::is_opaque,
            ),
        };
        Ok(in_flight)
    }

    /// De-pad the mapped readback rows into tightly packed RGBA.
    fn read_back(&self, view: &InFlightView) -> Result<Rendered, RenderError> {
        let slice = view.buffer.slice(..);
        let mut rgba = {
            #[cfg(not(target_arch = "wasm32"))]
            let mut rgba = Vec::with_capacity((view.unpadded_bytes_per_row * view.height) as usize);
            let data = slice.get_mapped_range().map_err(mapped_range_error)?;
            #[cfg(not(target_arch = "wasm32"))]
            {
                for row in 0..view.height {
                    let start = (row * view.padded_bytes_per_row) as usize;
                    rgba.extend_from_slice(
                        &data[start..start + view.unpadded_bytes_per_row as usize],
                    );
                }
                rgba
            }
            #[cfg(target_arch = "wasm32")]
            {
                // Dereferencing BufferView on WebGPU lazily copies the entire
                // mapping into a temporary WASM Vec. Copy from the JS mapping
                // directly into the owned image instead, before dropping/unmapping.
                let bytes = data.as_uint8array();
                if view.padded_bytes_per_row == view.unpadded_bytes_per_row {
                    bytes.to_vec()
                } else {
                    let row_bytes = view.unpadded_bytes_per_row as usize;
                    let mut rgba = vec![0; row_bytes * view.height as usize];
                    for (row, output) in rgba.chunks_exact_mut(row_bytes).enumerate() {
                        let start = row as u32 * view.padded_bytes_per_row;
                        bytes
                            .subarray(start, start + view.unpadded_bytes_per_row)
                            .copy_to(output);
                    }
                    rgba
                }
            }
        };
        view.buffer.unmap();
        self.take_uncaptured()?;
        // The sRGB target stores encoded premultiplied-linear RGB. Convert to
        // the public straight-alpha contract after every cap/edge blend,
        // rather than unpremultiplying the surface pass prematurely.
        // The output pass composites every pixel over the requested background;
        // an opaque background therefore resolves to alpha 255, including lines,
        // transparent surfaces and transmission. Its straight RGB is already final.
        // Snapshot this per submitted view: a later overlapping view may differ.
        if !view.opaque_background {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                let alpha = pixel[3];
                if alpha > 0 && alpha < 255 {
                    for channel in &mut pixel[..3] {
                        *channel = crate::texture::encoded(
                            crate::texture::linear(*channel, true) * 255.0 / f32::from(alpha),
                            true,
                        );
                    }
                }
            }
        }
        Ok(Rendered {
            rgba,
            width: view.unpadded_bytes_per_row / 4,
            height: view.height,
        })
    }

    /// Wait for one in-flight view and read its pixels back (native: blocks on
    /// the submission's poll, which also delivers the map callback).
    #[cfg(not(target_arch = "wasm32"))]
    fn finish_view_blocking(&self, mut view: InFlightView) -> Result<Rendered, RenderError> {
        if let Err(error) = self.state.device.poll(wgpu::PollType::Wait {
            submission_index: Some(view.submission.clone()),
            timeout: None,
        }) {
            // A submission that failed validation never advances the device's
            // successful-submission index, so the wait fails with a symptom
            // ("submission index … not returned"); the uncaptured handler
            // already holds the cause, and that is the message to surface.
            self.take_uncaptured()?;
            return Err(poll_error(error));
        }
        // A callback that is missing after the awaited poll is a wgpu contract
        // violation, but not a reason to panic the host process: the wasm
        // sibling maps the same condition to `gpu:`, so this path does too.
        self.mapped(view.receiver.try_recv().ok().flatten())?;
        #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
        if let Some(probe) = &view.probe {
            let mut receipt = probe.read(self.state.queue.get_timestamp_period())?;
            let copy_started = std::time::Instant::now();
            let image = self.read_back(&view)?;
            receipt["cpuReadbackCopyMs"] =
                serde_json::json!(copy_started.elapsed().as_secs_f64() * 1000.0);
            self.profile.borrow_mut().push(receipt);
            return Ok(image);
        }
        self.read_back(&view)
    }

    /// Wait for one in-flight view and read its pixels back (wasm: the browser
    /// event loop delivers the map callback while other work proceeds).
    #[cfg(target_arch = "wasm32")]
    async fn finish_view(&self, mut view: InFlightView) -> Result<Rendered, RenderError> {
        self.mapped((&mut view.receiver).await.ok())?;
        self.read_back(&view)
    }

    /// The outcome of a readback's `map_async`, `None` when its callback never
    /// came: a missing callback is a wgpu contract violation, reported as
    /// `gpu:` rather than a panic of the host process.
    fn mapped(
        &self,
        received: Option<Result<(), wgpu::BufferAsyncError>>,
    ) -> Result<(), RenderError> {
        received
            .ok_or(RenderError::Gpu("map_async: callback dropped".into()))?
            .map_err(|error| map_error(error, self.take_uncaptured().err()))
    }

    /// Render one plan entry to raw pixels (overlay stamped, no encode).
    pub(crate) async fn render_entry_to_rgba(
        &mut self,
        scene: &SceneBuffers,
        presentation: &PresentationBuffers,
        entry: &PlanEntry,
    ) -> Result<Rendered, RenderError> {
        let in_flight = self.begin_view(scene, presentation, entry)?;
        #[cfg(not(target_arch = "wasm32"))]
        let mut rendered = self.finish_view_blocking(in_flight)?;
        #[cfg(target_arch = "wasm32")]
        let mut rendered = self.finish_view(in_flight).await?;
        if crate::annotated(&entry.options) {
            crate::capture_overlay::stamp_capture_overlay(
                &mut rendered,
                &entry.prepared,
                &mut Vec::new(),
            );
        }
        Ok(rendered)
    }

    /// THE render loop: every layer funnels a plan through here, so the
    /// executor's scheduling covers every consumer. View N+1's GPU pass is
    /// submitted before view N's pixels are consumed; on native, encodes fan
    /// out across scoped threads while the GPU keeps rendering.
    pub(crate) async fn execute_plan(
        &mut self,
        scene: &SceneBuffers,
        presentation: &PresentationBuffers,
        plan: &[PlanEntry],
        now: Option<&(dyn Fn() -> f64 + Sync)>,
    ) -> Result<(Vec<Vec<u8>>, Vec<ViewTimings>), RenderError> {
        if plan.len() == 1
            && let Some(targets) = &mut self.state.targets
        {
            targets.readback.truncate(1);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.execute_plan_native(scene, presentation, plan, now)
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.execute_plan_wasm(scene, presentation, plan, now).await
        }
    }

    /// Wait for one pipelined view (when there is one) and hand its frame to
    /// the encode workers. Shared by the loop body and the final flush so the
    /// executor has exactly one resolve path.
    #[cfg(not(target_arch = "wasm32"))]
    fn resolve_pending(
        &self,
        plan: &[PlanEntry],
        pending: Option<(usize, f64, InFlightView)>,
        sender: &std::sync::mpsc::Sender<(usize, Rendered, f64)>,
        now: Option<&(dyn Fn() -> f64 + Sync)>,
    ) -> Result<(), RenderError> {
        let Some((index, started, in_flight)) = pending else {
            return Ok(());
        };
        let finished = with_view_result(self.finish_view_blocking(in_flight), &plan[index].id);
        let elapsed = now.map_or(0.0, |clock| clock()) - started;
        let _ = sender.send((index, finished?, elapsed));
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn execute_plan_native(
        &mut self,
        scene: &SceneBuffers,
        presentation: &PresentationBuffers,
        plan: &[PlanEntry],
        now: Option<&(dyn Fn() -> f64 + Sync)>,
    ) -> Result<(Vec<Vec<u8>>, Vec<ViewTimings>), RenderError> {
        let clock = |now: Option<&(dyn Fn() -> f64 + Sync)>| now.map_or(0.0, |clock| clock());
        if let [entry] = plan {
            // Single view: no pipelining or worker to win anything with.
            let render_started = clock(now);
            let in_flight = self.begin_view(scene, presentation, entry)?;
            let rendered = with_view_result(self.finish_view_blocking(in_flight), &entry.id)?;
            let (bytes, timings) = encode_entry(
                entry,
                rendered,
                clock(now) - render_started,
                now,
                &mut Vec::new(),
            )?;
            return Ok((vec![bytes], vec![timings]));
        }

        type Slot = Option<Result<(Vec<u8>, ViewTimings), RenderError>>;
        let results: Mutex<Vec<Slot>> = Mutex::new((0..plan.len()).map(|_| None).collect());
        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(plan.len())
            .min(8);
        let (sender, receiver) = std::sync::mpsc::channel::<(usize, Rendered, f64)>();
        let receiver = Mutex::new(receiver);
        let render_result = std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut scratch = Vec::new();
                    loop {
                        let job = {
                            let receiver = receiver
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            receiver.recv()
                        };
                        let Ok((index, rendered, render)) = job else {
                            return;
                        };
                        let result =
                            encode_entry(&plan[index], rendered, render, now, &mut scratch);
                        results
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)[index] =
                            Some(result);
                    }
                });
            }

            let mut submit = |sender: &std::sync::mpsc::Sender<(usize, Rendered, f64)>| {
                let mut pending: Option<(usize, f64, InFlightView)> = None;
                for (index, entry) in plan.iter().enumerate() {
                    let started = clock(now);
                    let in_flight = self.begin_view(scene, presentation, entry)?;
                    let previous = pending.replace((index, started, in_flight));
                    self.resolve_pending(plan, previous, sender, now)?;
                }
                self.resolve_pending(plan, pending.take(), sender, now)
            };
            let outcome = submit(&sender);
            drop(sender);
            outcome
        });
        render_result?;

        let mut images = Vec::with_capacity(plan.len());
        let mut timings = Vec::with_capacity(plan.len());
        // In plan order so a failing view reports deterministically even when
        // encodes completed out of order.
        for slot in results
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            let (bytes, view_timings) =
                slot.expect("every submitted view is encoded before the scope joins")?;
            images.push(bytes);
            timings.push(view_timings);
        }
        Ok((images, timings))
    }

    #[cfg(target_arch = "wasm32")]
    async fn execute_plan_wasm(
        &mut self,
        scene: &SceneBuffers,
        presentation: &PresentationBuffers,
        plan: &[PlanEntry],
        now: Option<&(dyn Fn() -> f64 + Sync)>,
    ) -> Result<(Vec<Vec<u8>>, Vec<ViewTimings>), RenderError> {
        let clock = |now: Option<&(dyn Fn() -> f64 + Sync)>| now.map_or(0.0, |clock| clock());
        let mut images = Vec::with_capacity(plan.len());
        let mut timings = Vec::with_capacity(plan.len());
        let mut scratch = Vec::new();
        let mut pending: Option<(usize, f64, InFlightView)> = None;
        // Submit view N+1 before consuming view N, so the GPU renders under
        // the CPU's de-pad + overlay + encode of the previous view.
        for (index, entry) in plan.iter().enumerate() {
            let started = clock(now);
            let in_flight = self.begin_view(scene, presentation, entry)?;
            if let Some((prev_index, prev_started, prev_flight)) =
                pending.replace((index, started, in_flight))
            {
                let rendered =
                    with_view_result(self.finish_view(prev_flight).await, &plan[prev_index].id)?;
                let (bytes, view_timings) = encode_entry(
                    &plan[prev_index],
                    rendered,
                    clock(now) - prev_started,
                    now,
                    &mut scratch,
                )?;
                images.push(bytes);
                timings.push(view_timings);
            }
        }
        if let Some((index, started, in_flight)) = pending.take() {
            let rendered = with_view_result(self.finish_view(in_flight).await, &plan[index].id)?;
            let (bytes, view_timings) = encode_entry(
                &plan[index],
                rendered,
                clock(now) - started,
                now,
                &mut scratch,
            )?;
            images.push(bytes);
            timings.push(view_timings);
        }
        Ok((images, timings))
    }
}

/// Stamp the overlay (when requested) and encode one finished view. Pure CPU:
/// safe to run on worker threads.
fn encode_entry(
    entry: &PlanEntry,
    mut rendered: Rendered,
    render: f64,
    now: Option<&(dyn Fn() -> f64 + Sync)>,
    scratch: &mut Vec<u8>,
) -> Result<(Vec<u8>, ViewTimings), RenderError> {
    let clock = |now: Option<&(dyn Fn() -> f64 + Sync)>| now.map_or(0.0, |clock| clock());
    let overlay_started = clock(now);
    if crate::annotated(&entry.options) {
        crate::capture_overlay::stamp_capture_overlay(&mut rendered, &entry.prepared, scratch);
    }
    let overlay = clock(now) - overlay_started;
    let encode_started = clock(now);
    let bytes = with_view_result(encode_owned(rendered, entry.format), &entry.id)?;
    Ok((
        bytes,
        ViewTimings {
            render,
            overlay,
            encode: clock(now) - encode_started,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::encode;
    use glam::Vec2;

    fn scene() -> glb::Scene {
        let segments = [
            [[-1.0, -1.0, -1.0], [1.0, -1.0, -1.0]],
            [[-1.0, 1.0, -1.0], [1.0, 1.0, -1.0]],
            [[-1.0, -1.0, 1.0], [1.0, -1.0, 1.0]],
            [[-1.0, 1.0, 1.0], [1.0, 1.0, 1.0]],
        ];
        line_scene(&segments)
    }

    #[test]
    fn camera_visitor_skips_repeated_indices_without_changing_draw_visits() {
        let mut source = line_scene(&[[[0.0, 0.0, 0.0], [1.0, 2.0, 3.0]]]);
        source.meshes[0].primitives[0].indices = vec![0, 1, 0, 1, 1, 0];
        // An unreferenced nonfinite/outlying position must never enter camera fitting.
        source.meshes[0].primitives[0]
            .positions
            .extend([f32::NAN, 1.0e30, 0.0]);
        let mut instance = source.instances[0].clone();
        instance.source_node_index = 1;
        instance.model = Mat4::from_translation(Vec3::X * 10.0);
        source.instances.push(instance);
        let options = RenderOptions::default();
        let mut draws = Vec::new();
        source
            .for_each_position(&options, &mut |p| draws.push(p))
            .expect("draws");
        assert_eq!(draws.len(), 12);
        let mut positions = glb::UniquePositions::new(&source);
        for _ in 0..3 {
            let mut unique = Vec::new();
            assert!(
                positions
                    .for_each_position(&options, &mut |p| unique.push(p))
                    .expect("camera")
            );
            assert_eq!(
                unique,
                vec![
                    Vec3::ZERO,
                    Vec3::new(1.0, 2.0, 3.0),
                    Vec3::new(10.0, 0.0, 0.0),
                    Vec3::new(11.0, 2.0, 3.0)
                ]
            );
        }
        let visits = std::cell::Cell::new(0);
        let mut visit = |_| visits.set(visits.get() + 1);
        assert!(
            positions
                .for_each_position(&options, &mut visit)
                .expect("visible")
        );
        assert!(visits.get() > 0);
        visits.set(0);
        for options in [
            RenderOptions {
                lines: false,
                ..options.clone()
            },
            RenderOptions {
                visible_primitives: Some(vec![]),
                ..options
            },
        ] {
            assert!(
                !positions
                    .for_each_position(&options, &mut visit)
                    .expect("hidden")
            );
        }
        assert_eq!(visits.get(), 0, "hidden visitors must not run");
        drop(positions);
        source.meshes[0].primitives[0].indices = vec![2, 0];
        assert_eq!(
            glb::UniquePositions::new(&source)
                .for_each_position(&RenderOptions::default(), &mut visit),
            Err("transformed POSITION values must be finite".into())
        );
    }

    #[test]
    fn unique_camera_matrices_match_full_draw_index_reference() {
        let mut sources = vec![
            glb::parse_glb(include_bytes!("../../../tests/fixtures/gear-12.glb")).expect("gear"),
            glb::parse_glb(include_bytes!(
                "../../../tests/fixtures/interleaved-instanced-lines.glb"
            ))
            .expect("instances"),
        ];
        for scale in [0.0_f32, 1.0e-12, 1.0, 1.0e12] {
            let mut source = line_scene(&[
                [[-scale, 0.0, -0.0], [scale, -0.0, 0.0]],
                [[0.0, scale, -scale], [-0.0, -scale, scale]],
            ]);
            source.meshes[0].primitives[0].indices = vec![0, 1, 0, 2, 1, 3, 0, 3];
            sources.push(source);
        }
        let bits = |camera: CameraState| {
            camera
                .view
                .to_cols_array()
                .into_iter()
                .chain(camera.projection.to_cols_array())
                .chain(camera.forward.to_array())
                .chain([camera.target_depth])
                .map(f32::to_bits)
                .collect::<Vec<_>>()
        };
        for source in &sources {
            let mut unique = glb::UniquePositions::new(source);
            let mut reference = glb::UniquePositions::all(source);
            for (direction, up) in [
                ([1.2, -1.7, 4.2], [0.0, 1.0, 0.0]),
                ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
                ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            ] {
                for projection in [
                    CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    CameraProjection::Perspective {
                        vertical_field_of_view_deg: 160.0,
                        zoom: 2.0,
                    },
                    CameraProjection::Orthographic {
                        vertical_span: None,
                        zoom: 1.0,
                    },
                ] {
                    for surfaces in [false, true] {
                        let options = RenderOptions {
                            width: 5120,
                            height: 2880,
                            surfaces,
                            camera: RenderCamera::Fit {
                                direction,
                                up,
                                padding_factor: 0.9,
                                projection,
                            },
                            ..RenderOptions::default()
                        };
                        let bounds = source.presented_bounds(&options);
                        assert!(
                            bounds.is_some(),
                            "fixture must exercise the camera reduction"
                        );
                        assert_eq!(
                            bits(camera_state_with_bounds(&mut unique, &options, bounds)),
                            bits(camera_state_with_bounds(&mut reference, &options, bounds))
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn camera_extents_preserve_extremes_signed_zero_and_empty_depth_fallback() {
        for points in [
            [[-0.0, 0.0, -0.0], [0.0, -0.0, 0.0]],
            [[1.0e-20, -1.0e-20, -1.0e-20], [-1.0e-20, 1.0e-20, 1.0e-20]],
            [[-1.0e20, 1.0e20, -1.0e20], [1.0e20, -1.0e20, 1.0e20]],
            [[1.0, 2.0, 3.0], [-1.0, -2.0, 4.0]],
        ] {
            let scene = line_scene(&[points]);
            let options = RenderOptions::default();
            for view in [
                Mat4::IDENTITY,
                Mat4::from_translation(Vec3::new(1.0, -2.0, 3.0)),
            ] {
                let mut nearest = f32::INFINITY;
                let mut farthest = 0.0_f32;
                scene
                    .for_each_position(&options, &mut |p| {
                        let depth = -view.transform_point3(p).z;
                        if depth > 0.0 {
                            nearest = nearest.min(depth);
                            farthest = farthest.max(depth);
                        }
                    })
                    .expect("finite world positions");
                let mut xy = [0.0_f32; 2];
                scene
                    .for_each_position(&options, &mut |p| {
                        let p = view.transform_point3(p);
                        xy[0] = xy[0].max(p.x.abs());
                        xy[1] = xy[1].max(p.y.abs());
                    })
                    .expect("finite world positions");
                let fused =
                    camera_extents::<true>(&mut glb::UniquePositions::new(&scene), &options, view);
                assert_eq!(
                    [fused.nearest, fused.farthest, fused.max_x, fused.max_y].map(f32::to_bits),
                    [nearest, farthest, xy[0], xy[1]].map(f32::to_bits)
                );
                for fallback in [-2.0_f32, 0.0, 10.0] {
                    let expected = if farthest <= 0.0 {
                        let depth = fallback.max(1.0);
                        (depth * 0.001, depth * 2.0)
                    } else {
                        let near = (nearest * 0.5).max(farthest * 1e-6).max(f32::MIN_POSITIVE);
                        (near, (farthest * 2.0).max(near * 2.0))
                    };
                    for actual in [
                        fused.clip_planes(fallback),
                        position_clip_planes(
                            &mut glb::UniquePositions::new(&scene),
                            &options,
                            view,
                            fallback,
                        ),
                    ] {
                        assert_eq!(
                            [actual.0, actual.1].map(f32::to_bits),
                            [expected.0, expected.1].map(f32::to_bits)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn camera_extents_match_full_transform_bits_for_affine_views() {
        // Compare each point independently: aggregate extrema could hide a rounding
        // difference that changes near/far when a different vertex becomes nearest.
        let mut state = 0x913a_7bd5_u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state as i32 as f32) / i32::MAX as f32
        };
        let mut points = vec![Vec3::ZERO, Vec3::splat(-0.0)];
        for scale in [1.0e-20, 1.0e-6, 1.0, 1.0e6, 1.0e20] {
            for _ in 0..128 {
                points.push(Vec3::new(next(), next(), next()) * scale);
            }
        }
        for view in [
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::new(-3.7, 2.1, -0.01)),
            glam::camera::rh::view::look_at_mat4(Vec3::new(1.2, -1.7, 4.2), Vec3::ZERO, Vec3::Y),
            glam::camera::rh::view::look_at_mat4(Vec3::new(-9.3, 0.1, -0.2), Vec3::ONE, Vec3::Z),
            Mat4::from_scale_rotation_translation(
                Vec3::new(-1.0e-3, 7.1, 1.0e3),
                glam::Quat::from_euler(glam::EulerRot::XYZ, 0.7, -1.3, 2.9),
                Vec3::new(0.3, -0.2, 1.1),
            ),
        ] {
            for point in &points {
                let scene = line_scene(&[[point.to_array(), point.to_array()]]);
                for options in [
                    RenderOptions::default(),
                    RenderOptions {
                        lines: false,
                        ..RenderOptions::default()
                    },
                ] {
                    let full = camera_extents::<true>(
                        &mut glb::UniquePositions::new(&scene),
                        &options,
                        view,
                    );
                    // Keep the reference independent of both optimized paths.
                    // Per-point XYZ checks catch differences hidden by aggregate maxima.
                    let mut expected = [f32::INFINITY, 0.0_f32, 0.0_f32, 0.0_f32];
                    scene
                        .for_each_position(&options, &mut |position| {
                            let camera = view.transform_point3(position);
                            let depth = -camera.z;
                            if depth > 0.0 {
                                expected[0] = expected[0].min(depth);
                                expected[1] = expected[1].max(depth);
                            }
                            expected[2] = expected[2].max(camera.x.abs());
                            expected[3] = expected[3].max(camera.y.abs());
                        })
                        .expect("finite world positions");
                    assert_eq!(
                        [full.nearest, full.farthest, full.max_x, full.max_y].map(f32::to_bits),
                        expected.map(f32::to_bits),
                        "point={point:?}, view={view:?}",
                    );
                    let depth = camera_extents::<false>(
                        &mut glb::UniquePositions::new(&scene),
                        &options,
                        view,
                    );
                    assert_eq!(
                        [depth.nearest, depth.farthest].map(f32::to_bits),
                        [full.nearest, full.farthest].map(f32::to_bits),
                        "point={point:?}, view={view:?}",
                    );
                    assert_eq!([depth.max_x, depth.max_y], [0.0, 0.0]);
                    for fallback in [0.0, 1.0e-6, 1000.0] {
                        let a = depth.clip_planes(fallback);
                        let b = full.clip_planes(fallback);
                        assert_eq!([a.0, a.1].map(f32::to_bits), [b.0, b.1].map(f32::to_bits));
                    }
                }
            }
        }
    }

    #[test]
    fn fitted_orthographic_projection_matches_separate_draw_reductions() {
        let scene = glb::parse_glb(include_bytes!(
            "../../../tests/fixtures/interleaved-instanced-lines.glb"
        ))
        .expect("fixture");
        for (width, height) in [(5120, 2880), (432, 768), (8192, 1)] {
            for (direction, up) in [
                ([1.2, -1.7, 4.2], [0.0, 1.0, 0.0]),
                ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
                ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            ] {
                for surfaces in [false, true] {
                    for padding in [0.001, 0.9, 1.0] {
                        let options = RenderOptions {
                            width,
                            height,
                            surfaces,
                            camera: RenderCamera::Fit {
                                direction,
                                up,
                                padding_factor: padding,
                                projection: CameraProjection::Orthographic {
                                    vertical_span: None,
                                    zoom: 1.0,
                                },
                            },
                            ..RenderOptions::default()
                        };
                        let camera = camera_state(&scene, &options);
                        let (min, max) = scene.presented_bounds(&options).expect("bounds");
                        let center = (Vec3::from(min) + Vec3::from(max)) * 0.5;
                        let radius = (Vec3::from(max) - center).length();
                        // Independent original two-pass reference: retain transform and reduction order.
                        let mut nearest = f32::INFINITY;
                        let mut farthest = 0.0_f32;
                        scene
                            .for_each_position(&options, &mut |p| {
                                let depth = -camera.view.transform_point3(p).z;
                                if depth > 0.0 {
                                    nearest = nearest.min(depth);
                                    farthest = farthest.max(depth);
                                }
                            })
                            .expect("depth positions");
                        let near = (nearest * 0.5).max(farthest * 1e-6).max(f32::MIN_POSITIVE);
                        let far = (farthest * 2.0).max(near * 2.0);
                        let mut xy = [0.0_f32; 2];
                        scene
                            .for_each_position(&options, &mut |p| {
                                let p = camera.view.transform_point3(p);
                                xy[0] = xy[0].max(p.x.abs());
                                xy[1] = xy[1].max(p.y.abs());
                            })
                            .expect("extent positions");
                        let minimum = (radius * 0.001).max(f32::MIN_POSITIVE);
                        let mut hw = (xy[0] / padding.max(0.001)).max(minimum);
                        let mut hh = (xy[1] / padding.max(0.001)).max(minimum);
                        let aspect = width as f32 / height as f32;
                        if hw / hh < aspect {
                            hw = hh * aspect;
                        } else {
                            hh = hw / aspect;
                        }
                        let expected = glam::camera::rh::proj::directx::orthographic(
                            -hw, hw, -hh, hh, near, far,
                        );
                        assert_eq!(
                            camera.projection.to_cols_array().map(f32::to_bits),
                            expected.to_cols_array().map(f32::to_bits)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn raw_plan_encoding_transfers_the_finished_pixel_allocation() {
        for annotated in [false, true] {
            let options = RenderOptions {
                width: 128,
                height: 96,
                label: annotated.then(|| "A".into()),
                axes: annotated,
                ..RenderOptions::default()
            };
            let entry = PlanEntry {
                id: "owned-raw".into(),
                prepared: crate::capture_overlay::prepare_view(&scene(), &options)
                    .expect("prepared view"),
                options,
                format: ImageFormat::Raw,
            };
            let mut rgba = Vec::with_capacity(128 * 96 * 4 + 128);
            rgba.resize(128 * 96 * 4, 200);
            let allocation = rgba.as_ptr();
            let capacity = rgba.capacity();
            let rendered = Rendered {
                rgba,
                width: 128,
                height: 96,
            };
            let mut expected = Rendered {
                rgba: rendered.rgba.clone(),
                width: 128,
                height: 96,
            };
            if annotated {
                crate::capture_overlay::stamp_capture_overlay(
                    &mut expected,
                    &entry.prepared,
                    &mut Vec::new(),
                );
                assert_ne!(expected.rgba, rendered.rgba, "annotation must be exercised");
            }
            let (bytes, timings) =
                encode_entry(&entry, rendered, 7.0, None, &mut Vec::new()).expect("raw output");
            assert_eq!(bytes, expected.rgba);
            assert_eq!(
                bytes.as_ptr(),
                allocation,
                "owned raw output must not clone pixels"
            );
            assert_eq!(bytes.capacity(), capacity);
            assert_eq!(timings.render, 7.0);
        }
    }

    #[test]
    fn raw_plan_encoding_preserves_shape_errors_and_view_context() {
        let options = RenderOptions::default();
        let entry = PlanEntry {
            id: "invalid-raw".into(),
            prepared: crate::capture_overlay::prepare_view(&scene(), &options)
                .expect("prepared view"),
            options,
            format: ImageFormat::Raw,
        };
        for (width, height, len) in [
            (0, 1, 0),
            (1, 0, 0),
            (2, 1, 7),
            (1, 1, 5),
            (u32::MAX, u32::MAX, 4),
        ] {
            let rendered = Rendered {
                rgba: vec![0; len],
                width,
                height,
            };
            let expected = with_view_result(encode(&rendered, ImageFormat::Raw), &entry.id)
                .expect_err("borrowed shape error")
                .to_string();
            let error = encode_entry(&entry, rendered, 0.0, None, &mut Vec::new())
                .err()
                .expect("owned shape error");
            assert_eq!(error.to_string(), expected);
        }
    }

    fn assert_close(actual: Vec3, expected: Vec3) {
        assert!((actual - expected).length() < 1e-5);
    }

    fn assert_matrix_close(actual: Mat4, expected: Mat4) {
        for (actual, expected) in actual
            .to_cols_array()
            .into_iter()
            .zip(expected.to_cols_array())
        {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
    }

    fn referenced_positions(scene: &glb::Scene) -> Vec<Vec3> {
        let mut positions = Vec::new();
        scene
            .for_each_position(&RenderOptions::default(), &mut |position| {
                positions.push(position)
            })
            .expect("positions");
        positions
    }

    fn fixed_camera(projection: CameraProjection) -> RenderCamera {
        RenderCamera::Fixed {
            position: [0.0, 0.0, 10.0],
            target: [0.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            projection,
            clipping: Some(crate::ClipPlanes {
                near: 0.1,
                far: 100.0,
            }),
        }
    }

    fn line_scene(segments: &[[[f32; 3]; 2]]) -> glb::Scene {
        let (min, max) = segments.iter().flatten().fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(min, max), point| {
                let point = Vec3::from(*point);
                (min.min(point), max.max(point))
            },
        );
        let positions = segments
            .iter()
            .flat_map(|segment| segment.iter().flat_map(|point| point.iter().copied()))
            .collect::<Vec<_>>();
        let indices = (0..segments.len() as u32 * 2).collect();
        glb::Scene {
            meshes: vec![glb::MeshAsset {
                source_index: 0,
                manifold: None,
                primitives: vec![glb::Primitive {
                    source_index: 0,
                    mode: glb::MODE_LINES,
                    positions,
                    normals: Vec::new(),
                    indices,
                    surface_attributes: Vec::new(),
                    material: glb::Material {
                        base_color: [0.0, 0.0, 0.0, 1.0],
                        metallic: 0.0,
                        roughness: 1.0,
                        ..Material::default()
                    },
                }],
            }],
            instances: vec![glb::MeshInstance {
                source_node_index: 0,
                mesh_index: 0,
                model: Mat4::IDENTITY,
                normal_matrix: Mat4::IDENTITY,
            }],
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: Some((min.to_array(), max.to_array())),
            implicit: None,
        }
    }

    fn asymmetric_scene() -> glb::Scene {
        let positions = vec![
            -3.0, -1.0, -2.0, 2.0, 4.0, 1.0, 5.0, 0.0, -1.0, -1.0, 2.0, 3.0, 100.0, 100.0, 100.0,
        ];
        glb::Scene {
            meshes: vec![glb::MeshAsset {
                source_index: 0,
                manifold: None,
                primitives: vec![glb::Primitive {
                    source_index: 0,
                    mode: glb::MODE_LINES,
                    positions,
                    normals: Vec::new(),
                    indices: vec![0, 1, 2, 3],
                    surface_attributes: Vec::new(),
                    material: glb::Material {
                        base_color: [0.0, 0.0, 0.0, 1.0],
                        metallic: 0.0,
                        roughness: 1.0,
                        ..Material::default()
                    },
                }],
            }],
            instances: vec![glb::MeshInstance {
                source_node_index: 0,
                mesh_index: 0,
                model: Mat4::IDENTITY,
                normal_matrix: Mat4::IDENTITY,
            }],
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: Some(([-3.0, -1.0, -2.0], [5.0, 4.0, 3.0])),
            implicit: None,
        }
    }

    fn occluded_line_scene(include_line: bool) -> glb::Scene {
        let mut primitives = vec![glb::Primitive {
            source_index: 0,
            mode: glb::MODE_TRIANGLES,
            positions: vec![
                -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
            ],
            normals: [0.0, 0.0, 1.0].repeat(4),
            indices: vec![0, 1, 2, 0, 2, 3],
            surface_attributes: Vec::new(),
            material: glb::Material {
                base_color: [0.8, 0.8, 0.8, 1.0],
                metallic: 0.0,
                roughness: 1.0,
                ..Material::default()
            },
        }];
        if include_line {
            primitives.push(glb::Primitive {
                source_index: 1,
                mode: glb::MODE_LINES,
                positions: vec![-0.8, 0.0, -0.5, 0.8, 0.0, -0.5],
                normals: Vec::new(),
                indices: vec![0, 1],
                surface_attributes: Vec::new(),
                material: glb::Material {
                    base_color: [0.0, 0.0, 0.0, 1.0],
                    metallic: 0.0,
                    roughness: 1.0,
                    ..Material::default()
                },
            });
        }
        glb::Scene {
            meshes: vec![glb::MeshAsset {
                source_index: 0,
                manifold: None,
                primitives,
            }],
            instances: vec![glb::MeshInstance {
                source_node_index: 0,
                mesh_index: 0,
                model: Mat4::IDENTITY,
                normal_matrix: Mat4::IDENTITY,
            }],
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: Some(([-1.0, -1.0, -0.5], [1.0, 1.0, 0.0])),
            implicit: None,
        }
    }

    fn cube_scene() -> glb::Scene {
        let positions = vec![
            -1.0, -1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0, -1.0, -1.0, 1.0,
            1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -1.0, 1.0, 1.0,
        ];
        glb::Scene {
            meshes: vec![glb::MeshAsset {
                source_index: 0,
                manifold: None,
                primitives: vec![glb::Primitive {
                    source_index: 0,
                    mode: glb::MODE_TRIANGLES,
                    normals: positions.clone(),
                    positions,
                    indices: vec![
                        0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5, 0,
                        1, 5, 0, 5, 4, 3, 7, 6, 3, 6, 2,
                    ],
                    surface_attributes: Vec::new(),
                    material: glb::Material {
                        base_color: [0.5, 0.5, 0.5, 1.0],
                        metallic: 0.0,
                        roughness: 1.0,
                        ..Material::default()
                    },
                }],
            }],
            instances: vec![glb::MeshInstance {
                source_node_index: 0,
                mesh_index: 0,
                model: Mat4::IDENTITY,
                normal_matrix: Mat4::IDENTITY,
            }],
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: Some(([-1.0; 3], [1.0; 3])),
            implicit: None,
        }
    }

    fn render_test_scene(
        renderer: &mut Renderer,
        parsed: glb::Scene,
        options: RenderOptions,
    ) -> Rendered {
        let prepared = crate::capture_overlay::prepare_view(&parsed, &options).expect("camera");
        let entry = PlanEntry {
            id: "line".into(),
            options,
            format: ImageFormat::Raw,
            prepared,
        };
        let mut scene = Scene::new(parsed);
        let presentation = renderer
            .prepare_presentation(&scene.parsed, &entry.options)
            .expect("presentation");
        let buffers = renderer.ensure_uploaded(&mut scene).expect("line upload");
        let context = format!(
            "test render (texture_mask={:#x})",
            buffers.features.texture_mask
        );
        pollster::block_on(renderer.render_entry_to_rgba(buffers, &presentation, &entry))
            .expect(&context)
    }

    fn physical_sphere(material: Material) -> glb::Scene {
        let mut scene = cube_scene();
        let primitive = &mut scene.meshes[0].primitives[0];
        primitive.positions.clear();
        primitive.normals.clear();
        primitive.indices.clear();
        primitive.material = material;
        for row in 0..=32 {
            let theta = row as f32 * std::f32::consts::PI / 32.0;
            for column in 0..=64 {
                let phi = column as f32 * std::f32::consts::TAU / 64.0;
                let normal = [
                    theta.sin() * phi.cos(),
                    theta.cos(),
                    theta.sin() * phi.sin(),
                ];
                primitive.positions.extend(normal);
                primitive.normals.extend(normal);
                primitive.surface_attributes.push([
                    -phi.sin(),
                    0.0,
                    phi.cos(),
                    1.0,
                    column as f32 / 64.0,
                    row as f32 / 32.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                    1.0,
                    1.0,
                ]);
                if row < 32 && column < 64 {
                    let a = row * 65 + column;
                    let b = a + 65;
                    primitive.indices.extend([a, a + 1, b, b, a + 1, b + 1]);
                }
            }
        }
        scene
    }

    fn physical_options() -> RenderOptions {
        RenderOptions {
            width: 96,
            height: 96,
            lines: false,
            camera: fixed_camera(CameraProjection::Orthographic {
                vertical_span: Some(2.4),
                zoom: 1.0,
            }),
            background: Some([1.0; 4]),
            ..RenderOptions::default()
        }
    }

    #[test]
    fn ao_reads_mesh_normals_not_depth_reconstruction() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let options = RenderOptions {
            width: 128,
            height: 96,
            lines: false,
            ..RenderOptions::default()
        };
        // Identical depth, different interpolated normals: depth reconstruction
        // would see one surface, while the viewer's MRT normals see two.
        let mut flat = cube_scene();
        let primitive = &mut flat.meshes[0].primitives[0];
        primitive.normals.clear();
        glb::flat_shade(primitive).expect("flat shade");
        let smooth = cube_scene();
        let darkening = |renderer: &mut Renderer, scene: glb::Scene| -> Vec<i32> {
            let off = render_test_scene(
                renderer,
                scene.clone(),
                RenderOptions {
                    ao: None,
                    ..options.clone()
                },
            );
            let on = render_test_scene(renderer, scene, options.clone());
            off.rgba
                .iter()
                .zip(&on.rgba)
                .map(|(&off, &on)| i32::from(off) - i32::from(on))
                .collect()
        };
        let flat = darkening(&mut renderer, flat);
        let smooth = darkening(&mut renderer, smooth);
        let total = |map: &[i32]| map.iter().map(|&value| value.max(0)).sum::<i32>();
        let (smooth, flat) = (total(&smooth), total(&flat));
        assert!(
            smooth > flat + 1000,
            "smooth normals bend the GTAO horizon: {smooth} vs {flat}"
        );
        let targets = renderer.state.targets.as_ref().expect("targets");
        let normal = targets
            .ao
            .as_ref()
            .expect("AO targets")
            .normal_view
            .texture();
        assert_eq!(normal.format(), wgpu::TextureFormat::Rg8Unorm);
        assert_eq!((normal.width(), normal.height()), (128, 96));
        renderer
            .take_uncaptured()
            .expect("AO normal GPU validation");
    }

    #[test]
    fn synthesised_flat_normals_match_authored_face_normals() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let options = RenderOptions {
            width: 96,
            height: 96,
            lines: false,
            ..RenderOptions::default()
        };
        let mut synthesised = cube_scene();
        let primitive = &mut synthesised.meshes[0].primitives[0];
        primitive.normals.clear();
        glb::flat_shade(primitive).expect("flat shade");
        // Reference: the same corners with hand-authored axis normals.
        let mut authored = synthesised.clone();
        let primitive = &mut authored.meshes[0].primitives[0];
        primitive.normals = primitive
            .positions
            .as_chunks::<9>()
            .0
            .iter()
            .flat_map(|corners| {
                let axis = (0..3)
                    .find(|&k| corners[k] == corners[k + 3] && corners[k] == corners[k + 6])
                    .expect("axis-aligned face");
                let mut normal = [0.0; 3];
                normal[axis] = corners[axis];
                normal.repeat(3)
            })
            .collect();
        let flat = render_test_scene(&mut renderer, synthesised, options.clone());
        assert_eq!(
            flat.rgba,
            render_test_scene(&mut renderer, authored, options.clone()).rgba
        );
        let smooth = render_test_scene(&mut renderer, cube_scene(), options);
        assert_ne!(flat.rgba, smooth.rgba);
    }

    #[test]
    fn ao_uses_opaque_depth_and_zero_intensity_keeps_baseline_pixels() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let scene = glb::parse_glb(include_bytes!("../../../tests/fixtures/gear-12.glb"))
            .expect("gear fixture");
        let options = RenderOptions {
            width: 256,
            height: 256,
            lines: false,
            ao: None,
            ..RenderOptions::default()
        };
        let off = render_test_scene(&mut renderer, scene.clone(), options.clone());
        let zero = render_test_scene(
            &mut renderer,
            scene.clone(),
            RenderOptions {
                ao: Some(crate::AmbientOcclusion {
                    radius_pixels: None,
                    intensity: 0.0,
                    distance_falloff: 0.2,
                    ..crate::AmbientOcclusion::default()
                }),
                ..options.clone()
            },
        );
        let on = render_test_scene(
            &mut renderer,
            scene,
            RenderOptions {
                ao: Some(crate::AmbientOcclusion {
                    radius_pixels: None,
                    intensity: 3.0,
                    distance_falloff: 0.2,
                    ..crate::AmbientOcclusion::default()
                }),
                ..options
            },
        );
        assert_eq!(zero.rgba, off.rgba);
        let changed = on
            .rgba
            .iter()
            .zip(&off.rgba)
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 100, "AO changed only {changed} channels");
        // Per-vertex tangent/UV/color attributes select the other depth pipeline.
        let mut with_attributes = physical_options();
        with_attributes.ao = Some(crate::AmbientOcclusion {
            radius_pixels: None,
            intensity: 3.0,
            distance_falloff: 0.2,
            ..crate::AmbientOcclusion::default()
        });
        render_test_scene(
            &mut renderer,
            physical_sphere(Material::default()),
            with_attributes,
        );
        renderer.take_uncaptured().expect("AO GPU validation");
    }

    #[test]
    fn gtao_controls_each_change_output_and_explicit_defaults_do_not() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let scene = glb::parse_glb(include_bytes!("../../../tests/fixtures/gear-12.glb"))
            .expect("gear fixture");
        let render = |renderer: &mut Renderer, ao: crate::AmbientOcclusion| {
            render_test_scene(
                renderer,
                scene.clone(),
                RenderOptions {
                    width: 255,
                    height: 193,
                    lines: false,
                    ao: Some(ao),
                    ..RenderOptions::default()
                },
            )
            .rgba
        };
        let defaults = crate::AmbientOcclusion::default();
        let baseline = render(&mut renderer, defaults);
        assert_eq!(
            render(
                &mut renderer,
                crate::AmbientOcclusion {
                    distance_falloff: 0.5,
                    falloff_end_ratio: 22.0,
                    falloff_range: 0.8,
                    denoise_depth_tolerance: 0.1,
                    samples: 16,
                    resolution_scale: 0.5,
                    ..defaults
                }
            ),
            baseline
        );
        for (name, ao) in [
            (
                "falloffEndRatio",
                crate::AmbientOcclusion {
                    falloff_end_ratio: 0.5,
                    ..defaults
                },
            ),
            (
                "falloffRange",
                crate::AmbientOcclusion {
                    falloff_range: 0.1,
                    ..defaults
                },
            ),
            (
                "denoiseDepthTolerance",
                crate::AmbientOcclusion {
                    denoise_depth_tolerance: 2.0,
                    ..defaults
                },
            ),
            (
                "samples",
                crate::AmbientOcclusion {
                    samples: 40,
                    ..defaults
                },
            ),
            (
                "resolutionScale",
                crate::AmbientOcclusion {
                    resolution_scale: 1.0,
                    ..defaults
                },
            ),
        ] {
            let changed = render(&mut renderer, ao)
                .iter()
                .zip(&baseline)
                .filter(|(a, b)| a != b)
                .count();
            assert!(changed > 0, "ao.{name} left every pixel unchanged");
        }
        renderer
            .take_uncaptured()
            .expect("GTAO controls GPU validation");
    }

    #[test]
    fn ao_is_stable_across_cad_scene_scales() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let options = RenderOptions {
            width: 768,
            height: 576,
            lines: false,
            ao: Some(crate::AmbientOcclusion {
                radius_pixels: None,
                intensity: 3.0,
                distance_falloff: 0.2,
                ..crate::AmbientOcclusion::default()
            }),
            ..RenderOptions::default()
        };
        let small_cube = glb::parse_glb(include_bytes!("../../../tests/fixtures/cad-mm-cube.glb"))
            .expect("small CAD cube");
        let without_ao = render_test_scene(
            &mut renderer,
            small_cube.clone(),
            RenderOptions {
                ao: None,
                ..options.clone()
            },
        );
        let small = render_test_scene(&mut renderer, small_cube.clone(), options.clone());
        let mut large_cube = small_cube;
        for primitive in &mut large_cube.meshes[0].primitives {
            for position in &mut primitive.positions {
                *position *= 100.0;
            }
        }
        let large = render_test_scene(&mut renderer, large_cube, options);
        let mut error = 0u64;
        let mut count = 0u64;
        for (a, b) in large
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(small.rgba.as_chunks::<4>().0.iter())
        {
            if a[3] == 255 && b[3] == 255 {
                error += u64::from(
                    (0..3)
                        .map(|channel| a[channel].abs_diff(b[channel]))
                        .max()
                        .unwrap(),
                );
                count += 1;
            }
        }
        assert!(count > 100_000, "only {count} overlapping opaque pixels");
        let mean_error = error as f64 / count as f64;
        assert!(
            mean_error < 3.0,
            "AO changed with scene scale: mean RGB error {mean_error}"
        );
        // The planar left wall is far from contact edges. The old absolute
        // normal threshold darkened it by ~25 levels at millimetre scale.
        let mut wall_error = 0u64;
        for y in 240..330 {
            for x in 230..320 {
                let offset = ((y * 768 + x) * 4) as usize;
                wall_error += u64::from(small.rgba[offset].abs_diff(without_ao.rgba[offset]));
            }
        }
        assert!(
            wall_error as f64 / 8_100.0 < 3.0,
            "AO falsely darkened the planar millimetre-scale wall"
        );
    }

    #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
    #[test]
    fn profiling_preserves_pixels_and_drains_receipts() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let image = render_test_scene(&mut renderer, cube_scene(), physical_options());
        let hash = image.rgba.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        println!("profile image hash: {hash}");
        let receipts = renderer.take_profile();
        assert!(renderer.take_profile().is_empty(), "diagnostics must drain");
        if renderer
            .state
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            let frame = receipts
                .iter()
                .find(|r| r.get("passes").is_some())
                .expect("frame receipt");
            let passes = frame["passes"].as_array().unwrap();
            let begin = passes.first().unwrap()["beginTicks"].as_u64().unwrap();
            let end = passes.last().unwrap()["endTicks"].as_u64().unwrap();
            assert_eq!(frame["gpuSpanMs"].is_null(), begin == 0 || end < begin);
            for pass in passes {
                let begin = pass["beginTicks"].as_u64().unwrap();
                let end = pass["endTicks"].as_u64().unwrap();
                assert_eq!(pass["gpuMs"].is_null(), begin == 0 || end < begin);
            }
            assert!(frame["allocations"]["targetBytes"].as_u64().unwrap() > 0);
            let child =
                std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .args([
                        "--exact",
                        "render::tests::profiling_preserves_pixels_and_drains_receipts",
                        "--nocapture",
                    ])
                    .env("NANORASTER_GPU_PROFILE", "0")
                    .output()
                    .expect("query-free child");
            let stderr = String::from_utf8_lossy(&child.stderr);
            assert!(child.status.success(), "{stderr}");
            assert!(
                String::from_utf8_lossy(&child.stdout)
                    .contains(&format!("profile image hash: {hash}")),
                "profiling changed pixels"
            );
        } else {
            assert!(
                receipts.is_empty(),
                "query-free invocation retained diagnostics"
            );
        }
    }

    #[test]
    fn large_ao_preserves_native_depth_and_edges_and_has_no_frame_history() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let scene = glb::parse_glb(include_bytes!("../../../tests/fixtures/gear-12.glb"))
            .expect("gear fixture");
        let options = RenderOptions {
            width: 1537,
            height: 865,
            ao: Some(crate::AmbientOcclusion {
                radius_pixels: None,
                intensity: 3.0,
                distance_falloff: 0.2,
                ..crate::AmbientOcclusion::default()
            }),
            ..RenderOptions::default()
        };
        let first = render_test_scene(&mut renderer, scene.clone(), options.clone());
        let targets = renderer.state.targets.as_ref().unwrap();
        let ao = targets.ao.as_ref().unwrap();
        assert_eq!(
            (
                ao.depth_view.texture().width(),
                ao.depth_view.texture().height()
            ),
            (1537, 865)
        );
        assert_eq!(
            (
                ao.estimate_view.texture().width(),
                ao.estimate_view.texture().height()
            ),
            (769, 433)
        );
        assert_eq!(targets.depth_view.texture().sample_count(), 1);
        let off = render_test_scene(
            &mut renderer,
            scene.clone(),
            RenderOptions {
                ao: None,
                ..options.clone()
            },
        );
        // AO cannot affect geometric coverage. FXAA filters the AO-shaded
        // surfaces, as the viewer's does, so shading may change how it blends a
        // silhouette pixel, but alpha changes nowhere else; exact black
        // authored lines remain black because the edge pass follows the
        // surface composition.
        let (width, height) = (options.width as usize, options.height as usize);
        let alpha = |x: usize, y: usize| off.rgba[(y * width + x) * 4 + 3];
        let at_silhouette = |index: usize| {
            let (x, y) = (index % width, index / width);
            let around = (y.saturating_sub(1)..=(y + 1).min(height - 1)).flat_map(|y| {
                (x.saturating_sub(1)..=(x + 1).min(width - 1)).map(move |x| alpha(x, y))
            });
            let (low, high) = around.fold((255, 0), |(low, high), a| (a.min(low), a.max(high)));
            low < 255 && high > 0
        };
        let mut black = 0;
        for (index, (a, b)) in first
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(off.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            assert!(a[3] == b[3] || at_silhouette(index), "{a:?} {b:?}");
            if b[..3] == [0, 0, 0] && b[3] == 255 {
                assert_eq!(a, b);
                black += 1;
            }
        }
        assert!(black > 100, "fixture must exercise authored CAD edges");
        let repeated = render_test_scene(&mut renderer, scene.clone(), options.clone());
        assert_eq!(
            first.rgba, repeated.rgba,
            "AO must not rely on temporal history"
        );
        renderer.trim_targets();
        assert_eq!(
            first.rgba,
            render_test_scene(&mut renderer, scene, options).rgba
        );
        renderer.take_uncaptured().expect("large AO validation");
    }

    #[test]
    fn ao_thin_feature_ignores_missing_depth_neighbors() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut scene = occluded_line_scene(false);
        let strip = &mut scene.meshes[0].primitives[0];
        for vertex in strip.positions.as_chunks_mut::<3>().0 {
            vertex[0] = if vertex[0] < 0.0 { 0.0 } else { 0.009 };
            vertex[1] *= 0.5;
        }
        let mut neighbor = strip.clone();
        // Column 133 samples this front, one-pixel strip; the rear strip is context.
        for vertex in neighbor.positions.as_chunks_mut::<3>().0 {
            vertex[0] += 0.05;
            vertex[2] += 0.02;
        }
        scene.meshes[0].primitives.push(neighbor);
        let options = RenderOptions {
            width: 256,
            height: 256,
            lines: false,
            camera: fixed_camera(CameraProjection::Orthographic {
                vertical_span: Some(2.4),
                zoom: 1.0,
            }),
            ..RenderOptions::default()
        };
        let off = render_test_scene(&mut renderer, scene.clone(), options.clone());
        let on = render_test_scene(
            &mut renderer,
            scene,
            RenderOptions {
                ao: Some(crate::AmbientOcclusion {
                    radius_pixels: Some(16.0),
                    intensity: 3.0,
                    distance_falloff: 0.2,
                    ..crate::AmbientOcclusion::default()
                }),
                ..options
            },
        );
        let mut error = 0u64;
        for y in 112..145 {
            let pixel = ((y * 256 + 133) * 4) as usize;
            assert!(off.rgba[pixel] > 230, "thin strip must be visible");
            error += u64::from(off.rgba[pixel].abs_diff(on.rgba[pixel]));
        }
        assert!(
            error as f64 / 33.0 < 2.0,
            "AO darkened a thin isolated strip"
        );
    }

    #[test]
    fn glass_refracts_authored_edges_behind_it() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut scene = occluded_line_scene(true);
        scene.meshes[0].primitives[0].material = Material {
            base_color: [1.0; 4],
            metallic: 0.0,
            roughness: 0.0,
            transmission: [1.0, 0.0, 1.0, 0.0],
            ..Material::default()
        };
        let hidden = render_test_scene(&mut renderer, scene.clone(), physical_options());
        let visible = render_test_scene(
            &mut renderer,
            scene,
            RenderOptions {
                lines: true,
                ..physical_options()
            },
        );
        let center = (48 * 96 + 48) * 4;
        assert!(hidden.rgba[center] > 200);
        let pixel = &visible.rgba[center..center + 4];
        // Bicubic reconstruction softens a three-pixel line; it must still
        // strongly contrast with the empty transmission background.
        assert!(
            pixel[0] < 100,
            "authored edge vanished behind glass: {pixel:?}"
        );
    }

    #[test]
    fn clear_glass_preserves_transparent_background() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let glass = Material {
            base_color: [1.0; 4],
            metallic: 0.0,
            roughness: 0.1,
            transmission: [1.0, 0.0, 1.5, 0.0],
            ..Material::default()
        };
        let image = render_test_scene(
            &mut renderer,
            physical_sphere(glass),
            RenderOptions {
                background: None,
                ..physical_options()
            },
        );
        let center = ((image.height / 2 * image.width + image.width / 2) * 4) as usize;
        let pixel = &image.rgba[center..center + 4];
        assert!(
            pixel[3].abs_diff(128) <= 1,
            "clear glass incorrectly blocks the background: {pixel:?}"
        );
    }

    #[test]
    fn clearcoat_specialization_preserves_pixels_when_switching_scenes() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let base = Material {
            base_color: [0.55, 0.25, 0.12, 1.0],
            metallic: 0.6,
            roughness: 0.35,
            ..Material::default()
        };
        let plain = render_test_scene(
            &mut renderer,
            physical_sphere(base.clone()),
            physical_options(),
        );
        let mut coated = base.clone();
        coated.coat[0] = 1.0;
        coated.coat[1] = 0.1;
        let coat = render_test_scene(
            &mut renderer,
            physical_sphere(coated.clone()),
            physical_options(),
        );
        assert_ne!(plain.rgba, coat.rgba, "clearcoat must remain visible");
        for material in [base, coated] {
            let expected = if material.coat[0] == 0.0 {
                &plain
            } else {
                &coat
            };
            let repeated =
                render_test_scene(&mut renderer, physical_sphere(material), physical_options());
            assert_eq!(expected.rgba, repeated.rgba, "scene history changed pixels");
        }
        assert_eq!(
            renderer.counters.pipeline_sets,
            if cfg!(target_arch = "wasm32") { 3 } else { 2 },
            "reuse qualified specializations plus AO"
        );
    }

    #[test]
    fn physical_material_factors_produce_distinct_gpu_pixels() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let base = Material {
            base_color: [0.55, 0.25, 0.12, 1.0],
            metallic: 0.6,
            roughness: 0.35,
            ..Material::default()
        };
        let reference = render_test_scene(
            &mut renderer,
            physical_sphere(base.clone()),
            physical_options(),
        );
        let mut variants = Vec::new();
        let mut m = base.clone();
        m.anisotropy[0] = 0.9;
        variants.push(("anisotropy", m));
        let mut m = base.clone();
        m.coat[0] = 1.0;
        m.coat[1] = 0.1;
        variants.push(("clearcoat", m));
        let mut m = base.clone();
        m.emissive = [1.0, 0.3, 0.0, 0.0];
        variants.push(("emission", m));
        let mut m = base.clone();
        m.transmission[2] = 2.5;
        variants.push(("IOR", m));
        let mut m = base.clone();
        m.iridescence[0] = 1.0;
        variants.push(("iridescence", m));
        let mut m = base.clone();
        m.sheen = [0.4, 0.05, 0.2, 0.5];
        variants.push(("sheen", m));
        let mut m = base.clone();
        m.specular = [0.2, 1.0, 0.1, 0.1];
        variants.push(("specular", m));
        let mut m = base.clone();
        m.transmission[0] = 1.0;
        m.transmission[1] = 0.1;
        variants.push(("transmission", m));
        let mut m = base.clone();
        m.anisotropy[3] = 1.0;
        variants.push(("unlit", m));
        for (name, material) in variants {
            let image =
                render_test_scene(&mut renderer, physical_sphere(material), physical_options());
            let changed = image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(reference.rgba.as_chunks::<4>().0)
                .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 2))
                .count();
            assert!(
                changed > 100,
                "{name}: only {changed} materially changed pixels"
            );
        }
        let mut horizontal = base.clone();
        horizontal.anisotropy[0] = 0.9;
        let mut vertical = horizontal.clone();
        vertical.anisotropy[1] = 0.0;
        vertical.anisotropy[2] = 1.0;
        let left = render_test_scene(
            &mut renderer,
            physical_sphere(horizontal),
            physical_options(),
        );
        let right = render_test_scene(&mut renderer, physical_sphere(vertical), physical_options());
        assert_ne!(
            left.rgba, right.rgba,
            "anisotropy rotation must rotate the highlight"
        );
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    #[test]
    fn specular_color_above_one_clamps_f0_in_the_shader() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut render = |factor| {
            render_test_scene(
                &mut renderer,
                physical_sphere(Material {
                    base_color: [0.55, 0.25, 0.12, 1.0],
                    metallic: 0.0,
                    roughness: 0.35,
                    specular: [factor, factor, factor, 1.0],
                    ..Material::default()
                }),
                physical_options(),
            )
        };
        let unit = render(1.0);
        let high = render(100.0);
        let higher = render(200.0);
        assert_ne!(
            unit.rgba, high.rgba,
            "factor must not be clamped before shading"
        );
        assert_eq!(
            high.rgba, higher.rgba,
            "IOR-derived F0 must saturate at one"
        );
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    #[test]
    fn analytic_environments_prefilter_and_light_from_their_side() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let matte = || {
            physical_sphere(Material {
                base_color: [0.8, 0.8, 0.8, 1.0],
                metallic: 0.0,
                roughness: 1.0,
                ..Material::default()
            })
        };
        let environment_only = |source, intensity| {
            let mut options = physical_options();
            options.lighting.headlamp = None;
            options.lighting.ambient = 0.0;
            options.lighting.environment_source = source;
            options.lighting.environment_intensity = intensity;
            options
        };
        // One broad card straight overhead, in view space.
        let overhead = crate::EnvironmentSource::Analytic(crate::AnalyticEnvironment {
            surround: crate::EnvironmentSurround::default(),
            cards: vec![crate::EnvironmentCard {
                direction: [0.0, 1.0, 0.0],
                size: [90.0, 90.0],
                radiance: 4.0,
                roundness: 0.0,
                feather_degrees: 0.0,
                roll_degrees: 0.0,
            }],
        });
        let luminance = |image: &Rendered, x: u32, y: u32| {
            let index = ((y * image.width + x) * 4) as usize;
            image.rgba[index..index + 3]
                .iter()
                .map(|&channel| u32::from(channel))
                .sum::<u32>()
        };
        let lit = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(overhead.clone(), 1.0),
        );
        let (top, bottom) = (luminance(&lit, 48, 18), luminance(&lit, 48, 78));
        assert!(
            top > bottom + 120,
            "overhead card lights the top: {top} vs {bottom}"
        );

        // The kept environment is reused, and intensity scales it.
        let again = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(overhead.clone(), 1.0),
        );
        assert_eq!(lit.rgba, again.rgba);
        let brighter = render_test_scene(&mut renderer, matte(), environment_only(overhead, 2.0));
        assert!(luminance(&brighter, 48, 18) > top);

        // Cards facing the subject that add past the half-float maximum
        // saturate there: they light it as cards summing to exactly 65,504.
        let stacked = |radiances: &[f32]| {
            crate::EnvironmentSource::Analytic(crate::AnalyticEnvironment {
                surround: crate::EnvironmentSurround {
                    zenith: 4096.0,
                    horizon: 4096.0,
                    nadir: 4096.0,
                },
                cards: radiances
                    .iter()
                    .map(|&radiance| crate::EnvironmentCard {
                        direction: [0.0, 0.0, 1.0],
                        size: [170.0, 170.0],
                        radiance,
                        roundness: 0.0,
                        feather_degrees: 0.0,
                        roll_degrees: 0.0,
                    })
                    .collect(),
            })
        };
        let mut exact = vec![4096.0; 14];
        exact.push(4064.0);
        let scale = 1.0 / 65504.0;
        let saturated = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(stacked(&[4096.0; 16]), scale),
        );
        let limit = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(stacked(&exact), scale),
        );
        let (centre, clamped) = (luminance(&limit, 48, 48), luminance(&saturated, 48, 48));
        assert!(centre > 120, "{centre}");
        assert!(clamped.abs_diff(centre) <= 6, "{clamped} vs {centre}");

        // A surround alone grades by elevation: a bright zenith over a black
        // nadir lights the top, the reverse lights the bottom.
        let graded = |zenith, nadir| {
            crate::EnvironmentSource::Analytic(crate::AnalyticEnvironment {
                surround: crate::EnvironmentSurround {
                    zenith,
                    horizon: 0.0,
                    nadir,
                },
                cards: Vec::new(),
            })
        };
        let sky = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(graded(2.0, 0.0), 1.0),
        );
        let floor = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(graded(0.0, 2.0), 1.0),
        );
        assert!(luminance(&sky, 48, 18) > luminance(&sky, 48, 78) + 120);
        assert!(luminance(&floor, 48, 78) > luminance(&floor, 48, 18) + 120);

        // No cards and no surround is a black environment: the same pixels as
        // none at all.
        let black = render_test_scene(
            &mut renderer,
            matte(),
            environment_only(
                crate::EnvironmentSource::Analytic(crate::AnalyticEnvironment::default()),
                1.0,
            ),
        );
        let mut off = environment_only(crate::EnvironmentSource::Room, 1.0);
        off.lighting.environment = false;
        assert_eq!(
            black.rgba,
            render_test_scene(&mut renderer, matte(), off).rgba
        );

        // Switching back to the room restores its pixels exactly.
        let room = environment_only(crate::EnvironmentSource::Room, 1.0);
        let mut fresh =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let first = render_test_scene(&mut fresh, matte(), room.clone());
        assert_eq!(
            render_test_scene(&mut renderer, matte(), room).rgba,
            first.rgba
        );
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    /// The Tau viewer's softbox studio (tau#3616 final values).
    fn softbox() -> crate::EnvironmentSource {
        let card = |direction, size, radiance, roundness, feather_degrees| crate::EnvironmentCard {
            direction,
            size,
            radiance,
            roundness,
            feather_degrees,
            roll_degrees: 0.0,
        };
        crate::EnvironmentSource::Analytic(crate::AnalyticEnvironment {
            surround: crate::EnvironmentSurround {
                zenith: 1.2,
                horizon: 0.45,
                nadir: 0.15,
            },
            cards: vec![
                card([0.47, 0.574, 0.671], [20.0, 24.0], 30.0, 0.2, 1.5),
                card([-0.824, 0.309, 0.476], [4.0, 40.0], 24.0, 1.0, 1.0),
                card([0.925, 0.342, -0.163], [20.0, 30.0], 6.0, 0.2, 2.0),
                card([0.0, 0.966, 0.259], [40.0, 30.0], 2.5, 0.2, 4.0),
                card([-0.47, 0.342, -0.814], [3.0, 36.0], 10.0, 1.0, 1.0),
                card([0.47, 0.342, -0.814], [3.0, 36.0], 10.0, 1.0, 1.0),
            ],
        })
    }

    #[test]
    fn the_softbox_studio_reflects_its_key_and_renders_deterministically() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let sphere = |metallic, roughness| {
            physical_sphere(Material {
                base_color: [1.0, 1.0, 1.0, 1.0],
                metallic,
                roughness,
                ..Material::default()
            })
        };
        let studio = || {
            let mut options = physical_options();
            options.lighting.headlamp = None;
            options.lighting.ambient = 0.0;
            options.lighting.environment_source = softbox();
            options.background = Some([0.0, 0.0, 0.0, 1.0]);
            options
        };
        let peak = |image: &Rendered| {
            let (mut best, mut at) = (0u32, (0u32, 0u32));
            for y in 0..image.height {
                for x in 0..image.width {
                    let index = ((y * image.width + x) * 4) as usize;
                    let sum = image.rgba[index..index + 3]
                        .iter()
                        .map(|&c| u32::from(c))
                        .sum();
                    if sum > best {
                        (best, at) = (sum, (x, y));
                    }
                }
            }
            (best, at)
        };
        let mirror = render_test_scene(&mut renderer, sphere(1.0, 0.0), studio());
        let rough = render_test_scene(&mut renderer, sphere(1.0, 0.6), studio());
        let (mirror_peak, (x, y)) = peak(&mirror);
        // The key card sits up and to the right of the view axis, so a mirror
        // sphere shows its brightest highlight in the upper right quadrant.
        let (cx, cy) = (mirror.width / 2, mirror.height / 2);
        assert!(x > cx && y < cy, "key highlight at {x},{y}");
        assert!(mirror_peak >= 3 * 250, "key card saturates: {mirror_peak}");
        // Roughness spreads the cards: the rough sphere's peak is dimmer and
        // its pixels differ from the mirror's.
        assert!(peak(&rough).0 < mirror_peak);
        assert_ne!(mirror.rgba, rough.rgba);
        // The studio differs from the room, and repeats byte for byte on a
        // fresh renderer.
        let mut room = studio();
        room.lighting.environment_source = crate::EnvironmentSource::Room;
        assert_ne!(
            render_test_scene(&mut renderer, sphere(1.0, 0.0), room).rgba,
            mirror.rgba
        );
        let mut fresh =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        assert_eq!(
            render_test_scene(&mut fresh, sphere(1.0, 0.0), studio()).rgba,
            mirror.rgba
        );
        assert_eq!(
            render_test_scene(&mut fresh, sphere(1.0, 0.6), studio()).rgba,
            rough.rgba
        );
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    #[test]
    fn large_emission_stays_finite_through_hdr_and_display() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let material = Material {
            emissive: [100000.0, 100000.0, 100000.0, 0.0],
            ..Material::default()
        };
        let image = render_test_scene(&mut renderer, physical_sphere(material), physical_options());
        let center = ((image.height / 2 * image.width + image.width / 2) * 4) as usize;
        let pixel = &image.rgba[center..center + 4];
        assert!(
            pixel[..3].iter().all(|&channel| channel >= 250),
            "bright emitter must tone-map to white: {pixel:?}"
        );
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    /// three.js r184 `ToneMappingFunctions.js`, transcribed in f64 as the
    /// golden reference: `neutralToneMapping`, `acesFilmicToneMapping` (the TSL
    /// fit, whose `mat3` literals are row-major), `linearToneMapping`, and
    /// `NoToneMapping`, which skips exposure.
    fn three_tone_map(operator: crate::ToneMapping, color: [f64; 3], exposure: f64) -> [f64; 3] {
        let c = color.map(|channel| channel * exposure);
        match operator {
            crate::ToneMapping::None => color,
            crate::ToneMapping::Linear => c.map(|channel| channel.clamp(0.0, 1.0)),
            crate::ToneMapping::Aces => {
                let product = |m: [[f64; 3]; 3], v: [f64; 3]| {
                    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
                };
                let v = product(
                    [
                        [0.59719, 0.35458, 0.04823],
                        [0.07600, 0.90834, 0.01566],
                        [0.02840, 0.13383, 0.83777],
                    ],
                    c.map(|channel| channel / 0.6),
                );
                let fitted = v.map(|x| {
                    (x * (x + 0.0245786) - 0.000090537)
                        / (x * ((x + 0.4329510) * 0.983729) + 0.238081)
                });
                product(
                    [
                        [1.60475, -0.53108, -0.07367],
                        [-0.10208, 1.10813, -0.00605],
                        [-0.00327, -0.07276, 1.07602],
                    ],
                    fitted,
                )
                .map(|channel| channel.clamp(0.0, 1.0))
            }
            crate::ToneMapping::Neutral => {
                let start = 0.8 - 0.04;
                let x = c[0].min(c[1]).min(c[2]);
                let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
                let c = c.map(|channel| channel - offset);
                let peak = c[0].max(c[1]).max(c[2]);
                if peak < start {
                    return c;
                }
                let d = 1.0 - start;
                let new_peak = 1.0 - d * d / (peak + d - start);
                let c = c.map(|channel| channel * new_peak / peak);
                let g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
                c.map(|channel| channel + (new_peak - channel) * g)
            }
        }
    }

    #[test]
    fn tone_mapping_operators_match_three_formulas() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let encode = |linear: f64| {
            let linear = linear.clamp(0.0, 1.0);
            let srgb = if linear <= 0.003_130_8 {
                linear * 12.92
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            (srgb * 255.0).round() as i32
        };
        let center = (48 * 96 + 48) * 4;
        let mut outputs = Vec::new();
        for operator in [
            crate::ToneMapping::Neutral,
            crate::ToneMapping::Aces,
            crate::ToneMapping::Linear,
            crate::ToneMapping::None,
        ] {
            for (base, exposure) in [
                ([0.18, 0.4, 0.7], 1.0),
                ([0.18, 0.4, 0.7], 3.0),
                ([0.9, 0.5, 0.05], 0.6),
                // A zero channel exercises the linear segment of the sRGB encode.
                ([0.0, 0.03, 0.9], 2.0),
            ] {
                let mut material = Material {
                    base_color: [base[0], base[1], base[2], 1.0],
                    ..Material::default()
                };
                material.anisotropy[3] = 1.0;
                let mut options = physical_options();
                options.ao = None;
                options.tone_mapping = operator;
                options.lighting.exposure = exposure;
                let image = render_test_scene(&mut renderer, physical_sphere(material), options);
                let expected = three_tone_map(operator, base.map(f64::from), f64::from(exposure));
                for (channel, &linear) in expected.iter().enumerate() {
                    let actual = i32::from(image.rgba[center + channel]);
                    let want = encode(linear);
                    assert!(
                        actual.abs_diff(want) <= 1,
                        "{operator:?} {base:?}x{exposure} channel {channel}: {actual} vs {want}"
                    );
                }
                outputs.push(image.rgba[center..center + 3].to_vec());
            }
        }
        // The operators are distinguishable on these inputs: each changes the output.
        for (index, output) in outputs.iter().enumerate().skip(4) {
            assert_ne!(output, &outputs[index % 4], "case {index} matches neutral");
        }
        renderer
            .take_uncaptured()
            .expect("tone mapping GPU validation");
    }

    #[test]
    fn unlit_ignores_lighting_but_uses_display_transform_and_mask_discards_pixels() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut material = Material {
            base_color: [0.18, 0.4, 0.7, 1.0],
            ..Material::default()
        };
        material.anisotropy[3] = 1.0;
        let mut options = physical_options();
        let first = render_test_scene(
            &mut renderer,
            physical_sphere(material.clone()),
            options.clone(),
        );
        options.lighting.ambient = 0.0;
        options.lighting.environment = false;
        options.lighting.lights.clear();
        options.lighting.headlamp = None;
        let second = render_test_scene(
            &mut renderer,
            physical_sphere(material.clone()),
            options.clone(),
        );
        let center = (48 * 96 + 48) * 4;
        for (&a, &b) in first.rgba[center..center + 4]
            .iter()
            .zip(&second.rgba[center..center + 4])
        {
            assert!(a.abs_diff(b) <= 1);
        }
        for (channel, expected) in [105u8, 162, 212].into_iter().enumerate() {
            assert!(second.rgba[center + channel].abs_diff(expected) <= 1);
        }
        options.lighting.exposure = 4.0;
        let exposed = render_test_scene(
            &mut renderer,
            physical_sphere(material.clone()),
            options.clone(),
        );
        assert!(
            exposed.rgba[center] > second.rgba[center] + 30,
            "exposure applies to unlit glTF colors"
        );
        material.alpha_mode = 1.0;
        material.base_color[3] = 0.2;
        let hidden = render_test_scene(&mut renderer, physical_sphere(material), options);
        assert!(
            hidden.rgba.iter().all(|&v| v == 255),
            "MASK leaves the background unchanged"
        );
    }

    fn constant_map(scene: &mut glb::Scene, slot: usize, rgba: [u8; 4], srgb: bool) {
        let mut data = [0.0; 16];
        data[..4].copy_from_slice(&[1u32, 1, 1, 1].map(f32::from_bits));
        data[4..8].copy_from_slice(
            &[
                0u32,
                33071,
                33071,
                1 | (9729 << 1) | (u32::from(srgb) << 16),
            ]
            .map(f32::from_bits),
        );
        data[8..12].copy_from_slice(&[1.0, 0.0, 1.0, 1.0]);
        scene.meshes[0].primitives[0].material.textures[slot].data = data;
        scene.texture_pixels.push(u32::from_le_bytes(rgba));
    }

    #[test]
    fn material_maps_match_factor_equivalents_in_their_declared_channels_and_color_spaces() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let rgba = [8u8, 128, 192, 96];
        let linear = rgba.map(|v| f32::from(v) / 255.0);
        let srgb = linear.map(|v| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        for slot in [0, 1, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15, 16] {
            let mut m = Material {
                base_color: [0.6, 0.4, 0.2, 1.0],
                metallic: 0.2,
                roughness: 0.6,
                ..Material::default()
            };
            match slot {
                4 => m.emissive = [1.0, 0.5, 0.25, 0.0],
                5 => m.anisotropy[0] = 0.8,
                6 | 7 => {
                    m.coat[0] = 1.0;
                    m.coat[1] = 0.5;
                }
                9 | 10 => m.iridescence[0] = 1.0,
                11 | 12 => m.sheen = [0.5, 0.3, 0.1, 0.8],
                15 | 16 => {
                    m.transmission[0] = 0.9;
                    m.transmission[1] = 0.5;
                    m.attenuation = [0.8, 0.5, 0.3, 1.0];
                }
                _ => {}
            }
            let mut expected = m.clone();
            match slot {
                0 => {
                    for (i, value) in srgb.iter().enumerate().take(3) {
                        expected.base_color[i] *= value;
                    }
                }
                1 => {
                    expected.roughness *= linear[1];
                    expected.metallic *= linear[2];
                }
                4 => {
                    for (i, value) in srgb.iter().enumerate().take(3) {
                        expected.emissive[i] *= value;
                    }
                }
                5 => {
                    expected.anisotropy[0] *= linear[2];
                    let x = linear[0] * 2.0 - 1.0;
                    let y = linear[1] * 2.0 - 1.0;
                    let length = x.hypot(y);
                    expected.anisotropy[1] = x / length;
                    expected.anisotropy[2] = y / length;
                }
                6 => expected.coat[0] *= linear[0],
                7 => expected.coat[1] *= linear[1],
                9 => expected.iridescence[0] *= linear[0],
                10 => {
                    expected.iridescence[3] = expected.iridescence[2]
                        + (expected.iridescence[3] - expected.iridescence[2]) * linear[1]
                }
                11 => {
                    for (i, value) in srgb.iter().enumerate().take(3) {
                        expected.sheen[i] *= value;
                    }
                }
                12 => expected.sheen[3] *= linear[3],
                13 => expected.specular[3] *= linear[3],
                14 => {
                    for (i, value) in srgb.iter().enumerate().take(3) {
                        expected.specular[i] *= value;
                    }
                }
                15 => expected.transmission[0] *= linear[0],
                _ => expected.transmission[1] *= linear[1], // Last listed slot: thickness (16).
            }
            let baseline = render_test_scene(
                &mut renderer,
                physical_sphere(m.clone()),
                physical_options(),
            );
            let mut mapped = physical_sphere(m);
            constant_map(&mut mapped, slot, rgba, matches!(slot, 0 | 4 | 11 | 14));
            let actual = render_test_scene(&mut renderer, mapped, physical_options());
            let reference =
                render_test_scene(&mut renderer, physical_sphere(expected), physical_options());
            let max_error = actual
                .rgba
                .iter()
                .zip(&reference.rgba)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(
                max_error <= 3,
                "map {slot}: factor/color-space equivalence failed by {max_error} codes"
            );
            assert_ne!(
                actual.rgba, baseline.rgba,
                "map {slot} must have a visible effect"
            );
        }
        renderer
            .take_uncaptured()
            .expect("no GPU validation errors");
    }

    #[test]
    fn clearcoat_normal_and_surface_normal_maps_render_on_a_fresh_device() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        // Keep vector maps independent of the scalar-map pipeline cache and
        // exercise clearcoat first, including a zero-strength neutral check.
        for slot in [8, 2, 3] {
            let mut material = Material {
                roughness: 0.3,
                metallic: 0.0,
                ..Material::default()
            };
            material.coat[0] = 1.0;
            let base = physical_sphere(material.clone());
            let reference = render_test_scene(&mut renderer, base.clone(), physical_options());
            let mut mapped = base;
            constant_map(&mut mapped, slot, [192, 64, 192, 255], false);
            let actual = render_test_scene(&mut renderer, mapped.clone(), physical_options());
            assert_ne!(actual.rgba, reference.rgba, "map {slot}");
            if slot == 3 {
                mapped.meshes[0].primitives[0].material.misc[1] = 0.0;
            } else if slot == 2 {
                mapped.meshes[0].primitives[0].material.misc[0] = 0.0;
            } else {
                mapped.meshes[0].primitives[0].material.coat[3] = 0.0;
            }
            let disabled = render_test_scene(&mut renderer, mapped, physical_options());
            assert_eq!(
                disabled.rgba, reference.rgba,
                "map {slot} scale zero is neutral"
            );
        }
        renderer
            .take_uncaptured()
            .expect("no GPU validation errors");
    }

    #[test]
    fn glass_transmits_opaque_geometry_and_volume_absorption_scales_with_path_length() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut glass = Material {
            base_color: [1.0; 4],
            metallic: 0.0,
            roughness: 0.01,
            ..Material::default()
        };
        glass.transmission = [1.0, 0.15, 1.5, 0.0];
        let mut scene = physical_sphere(glass.clone());
        let mut back = scene.meshes[0].clone();
        back.primitives[0].material = Material {
            base_color: [0.1, 0.7, 0.2, 1.0],
            ..Material::default()
        };
        back.primitives[0].material.anisotropy[3] = 1.0;
        scene.meshes.push(back);
        // fixed_camera looks down -Z; the opaque green sphere is behind the glass.
        scene.instances.push(glb::MeshInstance {
            mesh_index: 1,
            source_node_index: 1,
            model: Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)),
            normal_matrix: Mat4::IDENTITY,
        });
        let clear = render_test_scene(&mut renderer, scene.clone(), physical_options());
        let mut constant = scene.clone();
        constant.meshes[0].primitives[0].surface_attributes.clear();
        let without_attributes = render_test_scene(&mut renderer, constant, physical_options());
        assert_eq!(clear.rgba, without_attributes.rgba);
        let center = (48 * 96 + 48) * 4;
        assert!(
            clear.rgba[center + 1] > clear.rgba[center] + 40,
            "glass must reveal the green opaque part"
        );
        scene.meshes[0].primitives[0].material.attenuation = [0.7, 0.4, 0.2, 2.0];
        let absorbing = render_test_scene(&mut renderer, scene.clone(), physical_options());
        assert!(absorbing.rgba[center + 1] < clear.rgba[center + 1]);
        // Beer-Lambert depends on thickness / attenuationDistance, not either length alone.
        scene.meshes[0].primitives[0].material.transmission[1] *= 2.0;
        scene.meshes[0].primitives[0].material.attenuation[3] *= 0.5;
        let equivalent = render_test_scene(&mut renderer, scene, physical_options());
        for i in 0..3 {
            assert!(absorbing.rgba[center + i].abs_diff(equivalent.rgba[center + i]) <= 2);
        }
        renderer
            .take_uncaptured()
            .expect("no GPU validation errors");
    }

    #[test]
    fn opaque_readback_matches_conversion_across_overlapping_backgrounds() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let blended = Material {
            alpha_mode: 2.0,
            base_color: [0.2, 0.4, 0.8, 0.5],
            ..Material::default()
        };
        let glass = Material {
            transmission: [0.8, 0.0, 1.5, 0.0],
            ..Material::default()
        };
        for parsed in [
            cube_with_edges(true),
            physical_sphere(blended),
            physical_sphere(glass),
        ] {
            let mut scene = Scene::new(parsed);
            let make_entry = |alpha| {
                let options = RenderOptions {
                    background: Some([0.2, 0.4, 0.6, alpha]),
                    width: 127,
                    height: 85,
                    lines: true,
                    ..physical_options()
                };
                PlanEntry {
                    id: "background".into(),
                    prepared: crate::capture_overlay::prepare_view(&scene.parsed, &options)
                        .expect("camera"),
                    format: ImageFormat::Raw,
                    options,
                }
            };
            let entries = [make_entry(1.0), make_entry(0.5), make_entry(0.0)];
            let presentation = renderer
                .prepare_presentation(&scene.parsed, &entries[0].options)
                .expect("presentation");
            let buffers = renderer.ensure_uploaded(&mut scene).expect("upload");
            for index in 0..entries.len() {
                let first = renderer
                    .begin_view(buffers, &presentation, &entries[index])
                    .expect("first");
                let next = renderer
                    .begin_view(
                        buffers,
                        &presentation,
                        &entries[(index + 1) % entries.len()],
                    )
                    .expect("overlapping different background");
                let image = renderer.finish_view_blocking(first).expect("pixels");
                renderer.finish_view_blocking(next).expect("overlap pixels");
                let mut reference = renderer
                    .begin_view(buffers, &presentation, &entries[index])
                    .expect("reference");
                // Force the original full conversion as the independent oracle.
                reference.opaque_background = false;
                let reference = renderer.finish_view_blocking(reference).expect("converted");
                assert_eq!(image.rgba, reference.rgba);
                if index == 0 {
                    assert!(
                        image
                            .rgba
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .all(|pixel| pixel[3] == 255)
                    );
                } else {
                    assert!(
                        image
                            .rgba
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .any(|pixel| pixel[3] < 255)
                    );
                }
            }
        }
        renderer.destroy();
    }

    #[test]
    fn transparent_output_retains_straight_color_for_surfaces_edges_and_lines() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut material = Material {
            base_color: [0.18, 0.4, 0.7, 1.0],
            ..Material::default()
        };
        material.anisotropy[3] = 1.0;
        let mut options = physical_options();
        options.background = None;
        // Isolate straight-alpha coverage from intentional AO color attenuation.
        options.ao = None;
        let opaque = render_test_scene(
            &mut renderer,
            physical_sphere(material.clone()),
            options.clone(),
        );
        material.alpha_mode = 2.0;
        material.base_color[3] = 0.5;
        let blended = render_test_scene(
            &mut renderer,
            physical_sphere(material.clone()),
            options.clone(),
        );
        let mut line = cube_scene();
        line.meshes[0].primitives[0] = glb::Primitive {
            source_index: 0,
            mode: glb::MODE_LINES,
            positions: vec![-0.8, 0.0, 0.0, 0.8, 0.0, 0.0],
            indices: vec![0, 1],
            normals: Vec::new(),
            surface_attributes: Vec::new(),
            material,
        };
        options.lines = true;
        options.line_width = 4.0;
        let line = render_test_scene(&mut renderer, line, options);
        let center = (48 * 96 + 48) * 4;
        assert!(blended.rgba[center + 3].abs_diff(128) <= 1);
        for (image, expected_color) in [
            (opaque, [105u8, 162, 212]),
            (blended, [105, 162, 212]),
            (line, [118, 170, 218]),
        ] {
            let mut partial = 0;
            for pixel in image.rgba.as_chunks::<4>().0 {
                if pixel[3] == 0 {
                    assert_eq!(&pixel[..3], &[0; 3]);
                } else if pixel[3] < 255 {
                    partial += 1;
                    // FXAA leaves faint halo alphas whose 8-bit premultiplied
                    // colour cannot round-trip within a few levels.
                    if pixel[3] >= 32 {
                        for (channel, expected) in expected_color.into_iter().enumerate() {
                            assert!(pixel[channel].abs_diff(expected) <= 3, "{pixel:?}");
                        }
                    }
                }
            }
            assert!(
                partial > 50,
                "exercise partial coverage, not just opaque pixels"
            );
        }
    }

    #[test]
    fn opaque_background_lies_under_the_surfaces_in_linear_light() {
        // The Tau viewer draws its backdrop in the scene pass, then tone maps
        // and runs FXAA on the opaque frame and draws the edges over it, so
        // every partly covered pixel blends with the background in linear
        // light. Over black that is exactly the transparent render's
        // premultiplied image: FXAA sees the same colour either way.
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut options = physical_options();
        options.lines = true;
        options.background = None;
        let transparent = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        options.background = Some([0.0, 0.0, 0.0, 1.0]);
        let black = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        let (mut partial, mut unlike_encoded) = (0, 0);
        for (straight, shown) in transparent
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(black.rgba.as_chunks::<4>().0)
        {
            assert_eq!(shown[3], 255);
            let alpha = f32::from(straight[3]) / 255.0;
            partial += usize::from((1..255).contains(&straight[3]));
            for channel in 0..3 {
                let linear = crate::texture::encoded(
                    crate::texture::linear(straight[channel], true) * alpha,
                    true,
                );
                // Two 8-bit roundings of the transparent image, one of this one.
                assert!(
                    shown[channel].abs_diff(linear) <= 2,
                    "{straight:?} over black shows {shown:?}"
                );
                let encoded = f32::from(straight[channel]) * alpha;
                unlike_encoded += usize::from((f32::from(shown[channel]) - encoded).abs() > 4.0);
            }
        }
        assert!(
            partial > 50,
            "exercise partial coverage, not just opaque pixels"
        );
        assert!(
            unlike_encoded > 0,
            "a display-sRGB composite would pass too"
        );
        // Over a colour, uncovered pixels show it exactly and edges sit
        // nearer the linear-light blend than the display-sRGB one.
        let background = [0.2_f32, 0.4, 0.6];
        options.background = Some([background[0], background[1], background[2], 1.0]);
        let shown = render_test_scene(&mut renderer, cube_with_edges(false), options);
        let (mut linear_error, mut encoded_error) = (0.0, 0.0);
        for (straight, shown) in transparent
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(shown.rgba.as_chunks::<4>().0)
        {
            assert_eq!(shown[3], 255);
            let alpha = f32::from(straight[3]) / 255.0;
            for (channel, bg) in background.into_iter().enumerate() {
                if straight[3] == 0 {
                    assert!(shown[channel].abs_diff(crate::texture::encoded(bg, false)) <= 1);
                    continue;
                }
                let linear = crate::texture::encoded(
                    crate::texture::linear(straight[channel], true) * alpha
                        + crate::texture::linear(crate::texture::encoded(bg, false), true)
                            * (1.0 - alpha),
                    true,
                );
                let encoded = f32::from(straight[channel]) * alpha + bg * 255.0 * (1.0 - alpha);
                linear_error += f32::from(shown[channel].abs_diff(linear));
                encoded_error += (f32::from(shown[channel]) - encoded).abs();
            }
        }
        assert!(
            linear_error < encoded_error,
            "{linear_error} vs {encoded_error}"
        );
        renderer.destroy();
    }

    #[test]
    fn gradient_background_matches_the_viewer_backdrop_and_keeps_the_frame() {
        // The viewer's dark backdrop: four stops interpolated in display sRGB
        // down the image, dithered by half an 8-bit step.
        let stops = [
            ([0x19_u8, 0x19, 0x1c], 0.0_f32),
            ([0x1d, 0x1e, 0x21], 0.3),
            ([0x2b, 0x2c, 0x31], 0.78),
            ([0x2f, 0x30, 0x35], 1.0),
        ];
        let gradient = crate::BackgroundGradient {
            angle: 180.0,
            stops: stops
                .iter()
                .map(|(rgb, offset)| {
                    let [r, g, b] = rgb.map(|channel: u8| f32::from(channel) / 255.0);
                    ([r, g, b, 1.0], *offset)
                })
                .collect(),
        };
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut options = physical_options();
        options.surfaces = true;
        options.background = Some([1.0, 0.0, 0.0, 1.0]);
        let flat = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        options.background = None;
        options.background_gradient = Some(gradient.clone());
        let shown = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        let (width, height) = (options.width as usize, options.height as usize);
        let expected = |row: usize, channel: usize| {
            let y = (row as f64 + 0.5) / height as f64;
            let mut value = f64::from(stops[0].0[channel]) / 255.0;
            for pair in stops.windows(2) {
                let (start, end) = (f64::from(pair[0].1), f64::from(pair[1].1));
                let t = ((y - start) / (end - start).max(1e-6)).clamp(0.0, 1.0);
                value += (f64::from(pair[1].0[channel]) / 255.0 - value) * t;
            }
            value * 255.0
        };
        let mut dithered = 0;
        for (index, (flat, shown)) in flat
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(shown.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            assert_eq!(shown[3], 255);
            if flat[..3] != [255, 0, 0] {
                continue;
            }
            for (channel, value) in shown[..3].iter().enumerate() {
                let error = f64::from(*value) - expected(index / width, channel);
                // Half a step of dither, half a step of rounding, and the
                // sRGB transfer's `pow` precision (Metal measures 1.13).
                assert!(error.abs() <= 1.25, "{index}/{channel}: {error}");
                dithered += usize::from(error.abs() > 0.5);
            }
        }
        assert!(dithered > 0, "the dither reaches the output");
        // A bottom-to-top gradient mirrors the rows of the background.
        options.background_gradient = Some(crate::BackgroundGradient {
            angle: 0.0,
            ..gradient
        });
        let mirrored = render_test_scene(&mut renderer, cube_with_edges(false), options);
        let row = |image: &Rendered, row: usize| {
            image.rgba[row * width * 4..row * width * 4 + 4].to_vec()
        };
        assert!(row(&mirrored, 0)[2] > row(&mirrored, height - 1)[2]);
        assert!(row(&shown, 0)[2] < row(&shown, height - 1)[2]);
        renderer.destroy();
    }

    #[test]
    fn translucent_gradients_keep_their_transparency_and_glow_over_them() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut options = lamp_options();
        options.background_gradient = Some(crate::BackgroundGradient {
            angle: 90.0,
            stops: vec![([0.0, 0.0, 1.0, 0.0], 0.0), ([0.0, 0.0, 1.0, 0.5], 1.0)],
        });
        let shown = render_test_scene(&mut renderer, lamp_scene(), options.clone());
        let width = options.width as usize;
        let alpha = |image: &Rendered, x: usize| image.rgba[(width * 4 + x * 4) + 3];
        assert!(alpha(&shown, 0) <= 1);
        assert!((120..=135).contains(&alpha(&shown, width - 1)));
        options.bloom = Some(crate::Bloom::default());
        let glowing = render_test_scene(&mut renderer, lamp_scene(), options.clone());
        assert_ne!(shown.rgba, glowing.rgba);
        assert!(alpha(&glowing, 0) >= alpha(&shown, 0));
        renderer.destroy();
    }

    /// A cube with its edges as a line primitive; `hidden` keeps the three edges that meet at the
    /// corner facing away from a camera in the +X/+Z quadrant.
    /// A grey cube with edges, a small lamp in front of it, and a filament
    /// inside a glass box: light sources in both surface passes.
    fn lamp_scene() -> glb::Scene {
        let mut scene = cube_with_edges(false);
        let cube = scene.meshes[0].primitives[0].clone();
        let emissive = Material {
            emissive: [2.0, 1.0, 0.5, 0.0],
            ..cube.material.clone()
        };
        for (index, material) in [
            emissive,
            Material {
                base_color: [1.0; 4],
                roughness: 0.0,
                transmission: [1.0, 0.0, 1.5, 0.0],
                ..cube.material.clone()
            },
        ]
        .into_iter()
        .enumerate()
        {
            scene.meshes.push(glb::MeshAsset {
                source_index: index + 1,
                manifold: None,
                primitives: vec![glb::Primitive {
                    material,
                    ..cube.clone()
                }],
            });
        }
        for (mesh_index, scale, x) in [(1, 0.2, 0.5), (1, 0.08, -0.5), (2, 0.25, -0.5)] {
            let model = Mat4::from_scale_rotation_translation(
                Vec3::splat(scale),
                glam::Quat::IDENTITY,
                Vec3::new(x, x, 1.4),
            );
            scene.instances.push(glb::MeshInstance {
                source_node_index: scene.instances.len(),
                mesh_index,
                model,
                normal_matrix: model.inverse().transpose(),
            });
        }
        scene.bounds = Some(([-1.0; 3], [1.0, 1.0, 1.65]));
        scene
    }

    fn lamp_options() -> RenderOptions {
        RenderOptions {
            lines: true,
            background: Some([0.0, 0.0, 0.0, 1.0]),
            ..physical_options()
        }
    }

    #[test]
    fn light_sources_glow_over_the_frame_and_keep_their_emission_under_ao() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let render = |renderer: &mut Renderer, options: RenderOptions| {
            render_test_scene(renderer, lamp_scene(), options).rgba
        };
        let unlit_sources = RenderOptions {
            emitter_threshold: 100.0,
            ..lamp_options()
        };
        let plain = render(&mut renderer, unlit_sources.clone());
        // Without a source, bloom adds no pass and no pixel.
        let targets = renderer.counters().target_allocations;
        assert_eq!(
            render(
                &mut renderer,
                RenderOptions {
                    bloom: Some(crate::Bloom::default()),
                    ..unlit_sources
                }
            ),
            plain
        );
        assert_eq!(renderer.counters().target_allocations, targets);
        // AO lifts toward 1 by the emitted share: lighter on the lamp, never
        // darker beyond FXAA's rounding at its silhouette.
        let lifted = render(&mut renderer, lamp_options());
        assert!(
            lifted
                .iter()
                .zip(&plain)
                .all(|(a, b)| a.saturating_add(1) >= *b)
        );
        assert!(lifted.iter().zip(&plain).any(|(a, b)| a > b));
        // Without AO the emission target is not drawn and nothing changes.
        let no_ao = RenderOptions {
            ao: None,
            ..lamp_options()
        };
        assert_eq!(
            render(&mut renderer, no_ao.clone()),
            render(
                &mut renderer,
                RenderOptions {
                    emitter_threshold: 100.0,
                    ..no_ao
                }
            )
        );
        // The glow reaches over the black page, beyond the model, and is
        // brighter near the lamp than across the frame.
        let glowing = render(
            &mut renderer,
            RenderOptions {
                bloom: Some(crate::Bloom::default()),
                ..lamp_options()
            },
        );
        let luma = |image: &[u8], x: usize, y: usize| {
            let pixel = &image[(y * 96 + x) * 4..][..3];
            u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2])
        };
        assert_eq!(luma(&plain, 1, 1), 0);
        assert!(luma(&glowing, 1, 1) > 0);
        assert!(luma(&glowing, 72, 30) > luma(&plain, 72, 30));
        assert!(luma(&glowing, 72, 30) > luma(&glowing, 30, 90));
        // A stronger, wider bloom adds more light.
        let strong = render(
            &mut renderer,
            RenderOptions {
                bloom: Some(crate::Bloom {
                    strength: 2.0,
                    radius: 1.0,
                }),
                ..lamp_options()
            },
        );
        assert!(luma(&strong, 1, 1) > luma(&glowing, 1, 1));
        // Over transparency the halo carries its own coverage.
        let transparent = render(
            &mut renderer,
            RenderOptions {
                bloom: Some(crate::Bloom::default()),
                background: None,
                ..lamp_options()
            },
        );
        assert!(transparent[(96 + 1) * 4 + 3] > 0);
        // Without a tone map the glow still only brightens: a screen blend
        // takes at most 1.
        let untoned = RenderOptions {
            tone_mapping: crate::ToneMapping::None,
            ..lamp_options()
        };
        let flat = render(&mut renderer, untoned.clone());
        let flat_glow = render(
            &mut renderer,
            RenderOptions {
                bloom: Some(crate::Bloom {
                    strength: 3.0,
                    radius: 1.0,
                }),
                ..untoned
            },
        );
        // FXAA now filters the glow with the frame, as the viewer's does, so
        // a few edge pixels move; none goes dark, as an unclamped screen
        // factor would make it, and the frame as a whole brightens.
        let darker = flat
            .as_chunks::<4>()
            .0
            .iter()
            .zip(flat_glow.as_chunks::<4>().0)
            .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| b.saturating_add(1) < *a))
            .count();
        assert!(darker * 100 <= flat.len() / 4, "{darker} pixels darker");
        assert!(
            flat.iter()
                .zip(&flat_glow)
                .all(|(a, b)| b.saturating_add(32) >= *a)
        );
        let total = |image: &[u8]| image.iter().map(|&value| u64::from(value)).sum::<u64>();
        assert!(total(&flat_glow) > total(&flat));
        // A surface that emits nothing is never a light source, even at
        // threshold 0: the cube's grey faces add no target.
        let grey = render_test_scene(&mut renderer, cube_with_edges(false), lamp_options()).rgba;
        let targets = renderer.counters().target_allocations;
        assert_eq!(
            render_test_scene(
                &mut renderer,
                cube_with_edges(false),
                RenderOptions {
                    emitter_threshold: 0.0,
                    bloom: Some(crate::Bloom::default()),
                    ..lamp_options()
                },
            )
            .rgba,
            grey
        );
        assert_eq!(renderer.counters().target_allocations, targets);
        // Bloom comes and goes on one target set, deterministically.
        assert_eq!(render(&mut renderer, lamp_options()), lifted);
        assert_eq!(
            render(
                &mut renderer,
                RenderOptions {
                    bloom: Some(crate::Bloom::default()),
                    ..lamp_options()
                },
            ),
            glowing
        );
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    #[test]
    fn derived_lights_render_as_the_same_lights_stated_explicitly() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let render = |renderer: &mut Renderer, options: RenderOptions| {
            render_test_scene(renderer, lamp_scene(), options).rgba
        };
        let plain = render(&mut renderer, lamp_options());
        let derive = RenderOptions {
            emitter_lights: Some(crate::EmitterLights::default()),
            ..lamp_options()
        };
        let derived = render(&mut renderer, derive.clone());
        // The warm lamp tints the white cube around it.
        let warmth = |rgba: &[u8]| {
            rgba.as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| i64::from(pixel[0]) - i64::from(pixel[2]))
                .sum::<i64>()
        };
        assert!(warmth(&derived) > warmth(&plain) + 1000);
        // The seam: the same lights, stated in world space, give the same pixels.
        let lights = crate::emitter_lights::derive(
            &crate::emitter_lights::patches(&lamp_scene()),
            crate::DEFAULT_EMITTER_THRESHOLD,
            crate::EmitterLights::default(),
            crate::MAX_POSITIONAL_LIGHTS,
        );
        assert_eq!(lights.len(), 1);
        let explicit = RenderOptions {
            lighting: crate::ResolvedLighting {
                positional: lights.clone(),
                space: crate::LightingSpace::World,
                ..crate::ResolvedLighting::studio()
            },
            ..lamp_options()
        };
        assert_eq!(render(&mut renderer, explicit.clone()), derived);
        // Explicit lights come first and fill the four slots: none is derived.
        let full = RenderOptions {
            lighting: crate::ResolvedLighting {
                positional: vec![
                    crate::PositionalLight {
                        intensity: 0.0,
                        ..lights[0]
                    };
                    crate::MAX_POSITIONAL_LIGHTS
                ],
                ..crate::ResolvedLighting::studio()
            },
            ..derive.clone()
        };
        assert_eq!(render(&mut renderer, full), plain);
        // Hidden sources and threshold-excluded ones derive nothing.
        assert_eq!(
            render(
                &mut renderer,
                RenderOptions {
                    emitter_threshold: 100.0,
                    ..derive.clone()
                }
            ),
            render(
                &mut renderer,
                RenderOptions {
                    emitter_threshold: 100.0,
                    ..lamp_options()
                }
            )
        );
        // A spot lights only its cone: aimed away from the scene, it adds nothing.
        let away = RenderOptions {
            lighting: crate::ResolvedLighting {
                positional: vec![crate::PositionalLight {
                    position: [0.0, 0.0, 3.0],
                    color: [1.0; 3],
                    intensity: 1000.0,
                    spot: Some(crate::SpotCone {
                        direction: [0.0, 0.0, 1.0],
                        angle_degrees: 30.0,
                        penumbra: 0.0,
                    }),
                }],
                space: crate::LightingSpace::World,
                ..crate::ResolvedLighting::studio()
            },
            ..lamp_options()
        };
        assert_eq!(render(&mut renderer, away), plain);
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    #[test]
    fn section_caps_hide_the_light_sources_behind_them_from_the_bloom() {
        // A double-sided lamp cut through its middle and seen straight through
        // the cut: only the cap faces the camera, so the lamp's far wall emits
        // behind it and the bloom must add nothing.
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut lamp = cube_scene();
        let material = &mut lamp.meshes[0].primitives[0].material;
        material.emissive = [4.0, 4.0, 4.0, 0.0];
        material.coat[2] = 1.0;
        let options = RenderOptions {
            width: 64,
            height: 64,
            background: Some([0.0, 0.0, 0.0, 1.0]),
            camera: RenderCamera::Fixed {
                position: [5.0, 0.0, 0.0],
                target: [0.0; 3],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Orthographic {
                    vertical_span: Some(4.0),
                    zoom: 1.0,
                },
                clipping: Some(crate::ClipPlanes {
                    near: 0.1,
                    far: 100.0,
                }),
            },
            sections: Some(crate::Sections {
                planes: vec![crate::SectionPlane {
                    point: [0.0; 3],
                    normal: [-1.0, 0.0, 0.0],
                }],
                clip_surfaces: true,
                clip_lines: true,
            }),
            ..RenderOptions::default()
        };
        let plain = render_test_scene(&mut renderer, lamp.clone(), options.clone()).rgba;
        let bloom = RenderOptions {
            bloom: Some(crate::Bloom::default()),
            ..options.clone()
        };
        assert_eq!(
            render_test_scene(&mut renderer, lamp.clone(), bloom.clone()).rgba,
            plain
        );
        // Without the cap the far wall shows and glows.
        let uncut = RenderOptions {
            sections: None,
            ..bloom
        };
        let open = render_test_scene(&mut renderer, lamp, uncut).rgba;
        assert_ne!(open, plain);
        renderer.take_uncaptured().expect("no uncaptured GPU error");
    }

    fn cube_with_edges(hidden: bool) -> glb::Scene {
        let mut scene = cube_scene();
        let corners = scene.meshes[0].primitives[0].positions.clone();
        let mut indices = vec![1, 2, 2, 3, 4, 5, 5, 6, 6, 7, 7, 4, 1, 5, 2, 6, 3, 7];
        if hidden {
            indices.extend([0, 1, 0, 3, 0, 4]);
        }
        scene.meshes[0].primitives.push(glb::Primitive {
            source_index: 1,
            mode: glb::MODE_LINES,
            positions: corners,
            indices,
            normals: Vec::new(),
            surface_attributes: Vec::new(),
            material: glb::Material {
                base_color: [1.0, 0.0, 0.0, 1.0],
                metallic: 0.0,
                roughness: 1.0,
                ..Material::default()
            },
        });
        scene
    }

    #[test]
    fn hidden_edges_ending_on_a_face_boundary_leave_at_most_a_corner_tick() {
        // An edge behind a face that ends on the face's boundary (the far flank edges of a gear
        // tooth) shows through for as long as the surface bias exceeds what the stroke needs.
        // The viewer's margin (half the stroke plus half a pixel, for depth tested at pixel
        // centres) lets each of the three hidden edges show at most a faint tick where it meets
        // the outline, at any grazing angle or stroke width, and never along its length.
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut leaks = Vec::new();
        for line_width in [1.0, 3.0] {
            for elevation in [10.0_f32, 20.0, 35.0] {
                let (elevation, azimuth) = (elevation.to_radians(), 30.0_f32.to_radians());
                let direction = Vec3::new(
                    azimuth.sin() * elevation.cos(),
                    elevation.sin(),
                    azimuth.cos() * elevation.cos(),
                );
                let options = RenderOptions {
                    width: 256,
                    height: 256,
                    line_width,
                    background: Some([1.0; 4]),
                    camera: RenderCamera::Fixed {
                        position: (direction * 10.0).to_array(),
                        target: [0.0; 3],
                        up: [0.0, 1.0, 0.0],
                        projection: CameraProjection::Orthographic {
                            vertical_span: Some(4.0),
                            zoom: 1.0,
                        },
                        clipping: Some(crate::ClipPlanes {
                            near: 5.0,
                            far: 15.0,
                        }),
                    },
                    ..RenderOptions::default()
                };
                // A hidden edge's own stroke can overhang the silhouette at an outline
                // corner whatever the bias; a tick through a face lies inside it.
                let solid = render_test_scene(
                    &mut renderer,
                    cube_scene(),
                    RenderOptions {
                        lines: false,
                        ..options.clone()
                    },
                );
                let visible =
                    render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
                let all = render_test_scene(&mut renderer, cube_with_edges(true), options);
                let differences: Vec<u8> = solid
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(visible.rgba.as_chunks::<4>().0)
                    .zip(all.rgba.as_chunks::<4>().0)
                    .filter(|((solid, _), _)| solid[..3] != [255; 3])
                    .map(|((_, a), b)| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap())
                    .filter(|&difference| difference > 2)
                    .collect();
                leaks.push((
                    line_width,
                    elevation.to_degrees().round(),
                    differences.len(),
                    differences.iter().copied().max().unwrap_or(0),
                ));
            }
        }
        assert!(
            leaks.iter().all(|&(_, _, changed, _)| changed <= 6),
            "hidden edges showed through (width, elevation°, pixels, max level): {leaks:?}"
        );
    }

    #[test]
    fn alpha_blend_orders_surfaces_and_opaque_ignores_alpha() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut red = Material {
            base_color: [0.8, 0.05, 0.05, 0.5],
            alpha_mode: 2.0,
            metallic: 0.0,
            ..Material::default()
        };
        red.anisotropy[3] = 1.0;
        let mut scene = physical_sphere(red);
        let mut back = scene.meshes[0].clone();
        back.primitives[0].material.base_color = [0.05, 0.05, 0.8, 0.5];
        scene.meshes.push(back);
        scene.instances.push(glb::MeshInstance {
            mesh_index: 1,
            source_node_index: 1,
            model: Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)),
            normal_matrix: Mat4::IDENTITY,
        });
        let first = render_test_scene(&mut renderer, scene.clone(), physical_options());
        let mut constant = scene.clone();
        for mesh in &mut constant.meshes {
            mesh.primitives[0].surface_attributes.clear();
        }
        let without_attributes = render_test_scene(&mut renderer, constant, physical_options());
        assert_eq!(first.rgba, without_attributes.rgba);
        scene.instances.reverse();
        let reordered = render_test_scene(&mut renderer, scene.clone(), physical_options());
        assert_eq!(first.rgba, reordered.rgba);
        let center = (48 * 96 + 48) * 4;
        assert!(
            first.rgba[center] > first.rgba[center + 2],
            "front red layer must cover back blue layer"
        );
        scene.meshes[0].primitives[0].material.alpha_mode = 0.0;
        scene.meshes[0].primitives[0].material.base_color[3] = 0.0;
        let zero = render_test_scene(&mut renderer, scene.clone(), physical_options());
        scene.meshes[0].primitives[0].material.base_color[3] = 1.0;
        let one = render_test_scene(&mut renderer, scene, physical_options());
        assert_eq!(zero.rgba, one.rgba);
        assert!(one.rgba[center] > first.rgba[center]);
        renderer
            .take_uncaptured()
            .expect("no GPU validation errors");
    }

    #[test]
    fn frame_uniform_packs_point_and_spot_lights_in_view_space() {
        let spot = crate::PositionalLight {
            position: [1.0, 0.0, 0.0],
            color: [0.5, 1.0, 0.25],
            intensity: 4.0,
            spot: Some(crate::SpotCone {
                direction: [2.0, 0.0, 0.0],
                angle_degrees: 60.0,
                penumbra: 0.5,
            }),
        };
        let point = crate::PositionalLight { spot: None, ..spot };
        // A 90-degree yaw: world +x lands on view-space -z.
        let camera = CameraState {
            projection: Mat4::IDENTITY,
            view: Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2),
            forward: Vec3::NEG_Z,
            target_depth: 1.0,
        };
        let rig = |space| RenderOptions {
            lighting: crate::ResolvedLighting {
                positional: vec![spot],
                space,
                ..crate::ResolvedLighting::studio()
            },
            ..RenderOptions::default()
        };
        // View-space explicit lights are written as given; derived lights
        // are world space and follow, up to four in all.
        let data = frame_uniform(camera, &rig(crate::LightingSpace::View), &[point; 4]);
        assert_eq!(data[FRAME_SECTION_TAIL + 11].to_bits(), 4);
        let first = &data[FRAME_POSITIONAL..FRAME_POSITIONAL + FRAME_POSITIONAL_STRIDE];
        assert_eq!(&first[..3], [1.0, 0.0, 0.0]);
        assert!((first[3] - 0.5).abs() < 1e-6);
        assert_eq!(&first[4..7], [1.0, 0.0, 0.0]);
        assert!((first[7] - 30.0_f32.to_radians().cos()).abs() < 1e-6);
        assert_eq!(&first[8..], [2.0, 4.0, 1.0, 1.0]);
        let second = &data[FRAME_POSITIONAL + FRAME_POSITIONAL_STRIDE..][..FRAME_POSITIONAL_STRIDE];
        assert_close(Vec3::from_slice(&second[..3]), Vec3::NEG_Z);
        assert_eq!([second[3], second[7], second[11]], [-1.0, -1.0, 0.0]);
        // World-space explicit lights turn with the camera, cone included.
        let data = frame_uniform(camera, &rig(crate::LightingSpace::World), &[]);
        assert_eq!(data[FRAME_SECTION_TAIL + 11].to_bits(), 1);
        assert_close(
            Vec3::from_slice(&data[FRAME_POSITIONAL..][..3]),
            Vec3::NEG_Z,
        );
        assert_close(
            Vec3::from_slice(&data[FRAME_POSITIONAL + 4..][..3]),
            Vec3::NEG_Z,
        );
    }

    #[test]
    fn frame_uniform_packs_the_rig_at_the_offsets_wgsl_declares() {
        use crate::{LightingSpace, ResolvedLight, ResolvedLighting};

        // A 90-degree yaw: a world +x light must land on view-space -z.
        let view = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let options = RenderOptions {
            lighting: ResolvedLighting {
                positional: Vec::new(),
                lights: vec![ResolvedLight {
                    direction: [3.0, 0.0, 0.0],
                    color: [0.25, 0.5, 0.75],
                }],
                headlamp: None,
                ambient: 0.5,
                environment: false,
                environment_source: crate::EnvironmentSource::Room,
                environment_intensity: 3.0,
                space: LightingSpace::World,
                exposure: 2.0,
            },
            sections: Some(crate::Sections {
                planes: vec![crate::SectionPlane {
                    point: [2.0, 0.0, 0.0],
                    normal: [2.0, 0.0, 0.0],
                }],
                clip_surfaces: true,
                clip_lines: false,
            }),
            ..RenderOptions::default()
        };
        let camera = CameraState {
            projection: Mat4::IDENTITY,
            view,
            forward: Vec3::NEG_Z,
            target_depth: 1.0,
        };
        let data = frame_uniform(camera, &options, &[]);
        assert_close(
            Vec3::from_slice(&data[FRAME_LIGHTS..FRAME_LIGHTS + 3]),
            Vec3::NEG_Z,
        );
        assert_eq!(&data[FRAME_LIGHTS + 4..FRAME_LIGHTS + 7], [0.25, 0.5, 0.75]);
        assert_eq!(data[FRAME_TAIL].to_bits(), 1);
        assert_eq!(data[FRAME_TAIL + 1], 0.5);
        assert_eq!(data[FRAME_TAIL + 2], 2.0);
        // A switched-off environment writes zero whatever its intensity.
        assert_eq!(data[FRAME_TAIL + 3], 0.0);
        assert_eq!(
            &data[FRAME_SECTION_PLANES..FRAME_SECTION_PLANES + 4],
            [1.0, 0.0, 0.0, -2.0]
        );
        assert_eq!(data[FRAME_SECTION_TAIL].to_bits(), 1);
        assert_eq!(data[FRAME_SECTION_TAIL + 1].to_bits(), 1);
        assert_eq!(data[FRAME_SECTION_TAIL + 2].to_bits(), 0);
        assert!((data[35] - 0.05).abs() < 1.0e-6);
        // Unwritten slots stay zero, and the studio rig fills exactly three.
        assert_eq!(data[FRAME_LIGHTS + FRAME_LIGHT_STRIDE], 0.0);

        // The plane array is the limit: a full rig writes every slot up to the
        // tail and leaves the tail where `shader.wgsl` declares it.
        assert_eq!(MAX_SECTION_PLANES, 8);
        assert_eq!(FRAME_SECTION_TAIL, 136);
        assert_eq!(FRAME_FLOATS * 4, 832);
        // The AO passes own the visibility exponent; the display pass applies 1.
        assert_eq!(data[FRAME_SECTION_TAIL + 8], 1.0);
        // No line colour override: a negative alpha keeps authored colours.
        assert_eq!(data[FRAME_SECTION_TAIL + 15], -1.0);
        assert_eq!(
            &frame_uniform(
                camera,
                &RenderOptions {
                    line_color: Some([1.0, 0.0, 0.0, 0.5]),
                    ..RenderOptions::default()
                },
                &[],
            )[FRAME_SECTION_TAIL + 12..FRAME_SECTION_TAIL + 16],
            &[1.0, 0.0, 0.0, 0.5]
        );
        assert_eq!(
            frame_uniform(
                camera,
                &RenderOptions {
                    ao: Some(crate::AmbientOcclusion {
                        radius_pixels: None,
                        intensity: 2.0,
                        distance_falloff: 0.2,
                        ..crate::AmbientOcclusion::default()
                    }),
                    ..RenderOptions::default()
                },
                &[],
            )[FRAME_SECTION_TAIL + 8],
            1.0
        );
        let full = frame_uniform(
            camera,
            &RenderOptions {
                sections: Some(crate::Sections {
                    planes: (0..MAX_SECTION_PLANES)
                        .map(|index| crate::SectionPlane {
                            point: [index as f32 + 1.0, 0.0, 0.0],
                            normal: [1.0, 0.0, 0.0],
                        })
                        .collect(),
                    clip_surfaces: true,
                    clip_lines: true,
                }),
                ..RenderOptions::default()
            },
            &[],
        );
        assert_eq!(
            full[FRAME_SECTION_TAIL].to_bits(),
            MAX_SECTION_PLANES as u32
        );
        for index in 0..MAX_SECTION_PLANES {
            let base = FRAME_SECTION_PLANES + index * 4;
            assert_eq!(
                &full[base..base + 4],
                [1.0, 0.0, 0.0, -(index as f32 + 1.0)]
            );
        }

        let studio = frame_uniform(camera, &RenderOptions::default(), &[]);
        assert_eq!(studio[FRAME_TAIL].to_bits(), 1);
        assert_eq!(studio[FRAME_TAIL + 3], 1.0);
        // The headlamp is view space: it ignores the view matrix and its
        // (right, up, 2) offsets are only normalised.
        assert_close(
            Vec3::from_slice(&studio[FRAME_LIGHTS..FRAME_LIGHTS + 3]),
            Vec3::ONE.normalize(),
        );
        assert_eq!(&studio[FRAME_LIGHTS + 4..FRAME_LIGHTS + 7], [1.5; 3]);

        // The headlamp keeps the first slot and stays view-relative while a
        // world-space light beside it turns with the view.
        let mut both = options.clone();
        both.lighting.headlamp = Some(crate::Headlamp {
            intensity: 2.0,
            right_offset: -2.0,
            up_offset: 0.0,
        });
        both.lighting.environment = true;
        let data = frame_uniform(camera, &both, &[]);
        assert_eq!(data[FRAME_TAIL].to_bits(), 2);
        assert_close(
            Vec3::from_slice(&data[FRAME_LIGHTS..FRAME_LIGHTS + 3]),
            Vec3::new(-1.0, 0.0, 1.0).normalize(),
        );
        assert_eq!(&data[FRAME_LIGHTS + 4..FRAME_LIGHTS + 7], [2.0; 3]);
        let second = FRAME_LIGHTS + FRAME_LIGHT_STRIDE;
        assert_close(Vec3::from_slice(&data[second..second + 3]), Vec3::NEG_Z);
        assert_eq!(data[FRAME_TAIL + 3], 3.0);
    }

    #[test]
    fn default_camera_keeps_the_previous_isometric_direction() {
        let camera = camera_state(&scene(), &RenderOptions::default());
        assert_close(camera.forward, -Vec3::new(0.612_372_46, 0.5, 0.612_372_46));
        assert!(camera.target_depth.is_finite());
    }

    #[test]
    fn fitted_camera_honours_cartesian_direction_and_up() {
        for (direction, up) in [
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ] {
            for projection in [
                CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                },
                CameraProjection::Orthographic {
                    vertical_span: None,
                    zoom: 1.0,
                },
            ] {
                for (width, height) in [(800, 800), (400, 800), (800, 400)] {
                    let camera = camera_state(
                        &scene(),
                        &RenderOptions {
                            width,
                            height,
                            camera: RenderCamera::Fit {
                                direction,
                                up,
                                padding_factor: 0.9,
                                projection,
                            },
                            ..RenderOptions::default()
                        },
                    );
                    assert_close(camera.forward, -Vec3::from(direction));
                    assert_close(camera.view.transform_vector3(Vec3::from(up)), Vec3::Y);
                }
            }
        }
    }

    #[test]
    fn fitted_perspective_uses_the_exact_requested_frustum_and_contains_referenced_geometry() {
        let scene = asymmetric_scene();
        let points = referenced_positions(&scene);
        assert_eq!(
            points.len(),
            4,
            "unreferenced accessor values are not fit geometry"
        );
        for field_of_view in [1.0, 22.0, 45.0, 79.0, 90.0, 120.0, 143.0, 160.0, 179.0] {
            let camera = camera_state(
                &scene,
                &RenderOptions {
                    width: 640,
                    height: 480,
                    camera: RenderCamera::Fit {
                        direction: [0.612_372_46, 0.5, 0.612_372_46],
                        up: [0.0, 1.0, 0.0],
                        padding_factor: 0.9,
                        projection: CameraProjection::Perspective {
                            vertical_field_of_view_deg: field_of_view,
                            zoom: 1.0,
                        },
                    },
                    ..RenderOptions::default()
                },
            );
            let expected_scale = 1.0 / (field_of_view.to_radians() * 0.5).tan();
            assert!(
                (camera.projection.y_axis.y - expected_scale).abs() <= expected_scale.abs() * 2e-4,
                "{field_of_view}° projection contains a hidden fitted zoom"
            );
            let view_projection = camera.projection * camera.view;
            let mut ndc_min = Vec2::splat(f32::INFINITY);
            let mut ndc_max = Vec2::splat(f32::NEG_INFINITY);
            for &point in &points {
                let view = camera.view.transform_point3(point);
                assert!(
                    view.z < 0.0,
                    "{field_of_view}° put a referenced point behind the eye"
                );
                let clip = view_projection * point.extend(1.0);
                assert!(clip.w > 0.0);
                let ndc = clip.truncate() / clip.w;
                assert!(ndc.x.abs() <= 0.9001);
                assert!(ndc.y.abs() <= 0.9001);
                assert!((0.0..=1.0).contains(&ndc.z));
                ndc_min = ndc_min.min(ndc.truncate());
                ndc_max = ndc_max.max(ndc.truncate());
            }
            if field_of_view == 143.0 {
                let minimum = ndc_min.min_element();
                let maximum = ndc_max.max_element();
                assert!((minimum + 0.9).abs() < 2e-4);
                assert!((maximum - 0.9).abs() < 2e-4);

                let (min, max) = scene.bounds.expect("bounds");
                let center = (Vec3::from(min) + Vec3::from(max)) * 0.5;
                let direction = Vec3::new(0.612_372_46, 0.5, 0.612_372_46).normalize();
                let eye = camera.view.inverse().transform_point3(Vec3::ZERO);
                let center_to_eye = eye - center;
                let lateral = center_to_eye - direction * center_to_eye.dot(direction);
                assert!(
                    lateral.length() > 0.01,
                    "asymmetric geometry must translate the optical axis"
                );
            }
        }
    }

    #[test]
    fn fitted_gear_stays_contained_after_the_old_wide_fov_crossover() {
        let scene = glb::parse_glb(include_bytes!("../../../tests/fixtures/gear-12.glb"))
            .expect("gear fixture");
        for field_of_view in [143.0, 160.0, 179.0] {
            let camera = camera_state(
                &scene,
                &RenderOptions {
                    width: 192,
                    height: 192,
                    camera: RenderCamera::Fit {
                        direction: [1.2, -1.7, 4.2],
                        up: [0.0, 1.0, 0.0],
                        padding_factor: 0.9,
                        projection: CameraProjection::Perspective {
                            vertical_field_of_view_deg: field_of_view,
                            zoom: 1.0,
                        },
                    },
                    ..RenderOptions::default()
                },
            );
            let view_projection = camera.projection * camera.view;
            assert!(
                scene
                    .for_each_position(&RenderOptions::default(), &mut |position| {
                        let depth = -camera.view.transform_point3(position).z;
                        let clip = view_projection * position.extend(1.0);
                        let ndc = clip.truncate() / clip.w;
                        assert!(depth > 0.0, "{field_of_view}° point behind fitted eye");
                        assert!(ndc.is_finite());
                        assert!(ndc.x.abs() <= 0.9005);
                        assert!(ndc.y.abs() <= 0.9005);
                        assert!((0.0..=1.0).contains(&ndc.z));
                    })
                    .expect("gear positions")
            );
        }
    }

    #[test]
    fn orthographic_fit_centres_exact_referenced_intervals() {
        let scene = asymmetric_scene();
        let camera = camera_state(
            &scene,
            &RenderOptions {
                width: 400,
                height: 800,
                camera: RenderCamera::Fit {
                    direction: [1.0, 2.0, 3.0],
                    up: [0.0, 0.0, 1.0],
                    padding_factor: 0.9,
                    projection: CameraProjection::Orthographic {
                        vertical_span: None,
                        zoom: 1.0,
                    },
                },
                ..RenderOptions::default()
            },
        );
        let matrix = camera.projection * camera.view;
        let mut min = Vec2::splat(f32::INFINITY);
        let mut max = Vec2::splat(f32::NEG_INFINITY);
        for position in referenced_positions(&scene) {
            let ndc = (matrix * position.extend(1.0)).truncate();
            assert!(ndc.x.abs() <= 0.9001);
            assert!(ndc.y.abs() <= 0.9001);
            min = min.min(ndc.truncate());
            max = max.max(ndc.truncate());
        }
        let limiting = (min.min_element(), max.max_element());
        assert!((limiting.0 + 0.9).abs() < 2e-4);
        assert!((limiting.1 - 0.9).abs() < 2e-4);
    }

    #[test]
    fn exact_depths_drive_derived_clipping() {
        let scene = asymmetric_scene();
        let eye = Vec3::new(8.0, 6.0, 10.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let (near, far) = position_clip_planes(
            &mut glb::UniquePositions::new(&scene),
            &RenderOptions::default(),
            view,
            eye.length(),
        );
        let depths = referenced_positions(&scene)
            .into_iter()
            .map(|position| -view.transform_point3(position).z)
            .filter(|depth| *depth > 0.0)
            .collect::<Vec<_>>();
        let nearest = depths.iter().copied().reduce(f32::min).expect("nearest");
        let farthest = depths.iter().copied().reduce(f32::max).expect("farthest");
        assert!((near - nearest * 0.5).abs() < 1e-5);
        assert!((far - farthest * 2.0).abs() < 1e-5);
    }

    #[test]
    fn degenerate_and_extreme_finite_geometry_produces_finite_fit_matrices() {
        for scale in [0.0, 1e-9, 1e9] {
            let scene = line_scene(&[[[-scale, 0.0, 0.0], [scale, 0.0, 0.0]]]);
            for projection in [
                CameraProjection::Perspective {
                    vertical_field_of_view_deg: 179.0,
                    zoom: 1.0,
                },
                CameraProjection::Orthographic {
                    vertical_span: None,
                    zoom: 1.0,
                },
            ] {
                let camera = camera_state(
                    &scene,
                    &RenderOptions {
                        camera: RenderCamera::Fit {
                            direction: [1.0, 2.0, 3.0],
                            up: [0.0, 1.0, 0.0],
                            padding_factor: 0.9,
                            projection,
                        },
                        ..RenderOptions::default()
                    },
                );
                assert!(camera.view.is_finite());
                assert!(camera.projection.is_finite());
            }
        }
    }

    #[test]
    fn fitted_perspective_field_of_view_remains_effective_above_sixty_degrees() {
        let camera_at = |vertical_field_of_view_deg| {
            camera_state(
                &scene(),
                &RenderOptions {
                    camera: RenderCamera::Fit {
                        direction: [0.6, 0.5, 0.6],
                        up: [0.0, 1.0, 0.0],
                        padding_factor: 0.9,
                        projection: CameraProjection::Perspective {
                            vertical_field_of_view_deg,
                            zoom: 1.0,
                        },
                    },
                    ..RenderOptions::default()
                },
            )
        };

        let sixty = camera_at(60.0);
        let wide = camera_at(120.0);

        assert!(wide.target_depth < sixty.target_depth);
        assert_ne!(wide.projection, sixty.projection);
    }

    #[test]
    fn fixed_camera_honours_position_target_and_roll() {
        let base = RenderOptions {
            camera: RenderCamera::Fixed {
                position: [4.0, 5.0, 6.0],
                target: [1.0, 2.0, 3.0],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                },
                clipping: None,
            },
            ..RenderOptions::default()
        };
        let camera = camera_state(&scene(), &base);
        assert_close(camera.forward, Vec3::new(-3.0, -3.0, -3.0).normalize());
        assert_close(
            camera.view.transform_point3(Vec3::new(4.0, 5.0, 6.0)),
            Vec3::ZERO,
        );

        let rolled = camera_state(
            &scene(),
            &RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [4.0, 5.0, 6.0],
                    target: [1.0, 2.0, 3.0],
                    up: [1.0, -1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: None,
                },
                ..RenderOptions::default()
            },
        );
        assert_ne!(camera.view, rolled.view);
        assert_close(camera.forward, rolled.forward);
    }

    #[test]
    fn perspective_field_of_view_and_zoom_share_one_effective_frustum() {
        let field_of_view = 60.0_f32;
        let zoom = 2.0_f32;
        let effective =
            (2.0 * ((field_of_view.to_radians() * 0.5).tan() / zoom).atan()).to_degrees();
        let zoomed = camera_state(
            &scene(),
            &RenderOptions {
                camera: fixed_camera(CameraProjection::Perspective {
                    vertical_field_of_view_deg: field_of_view,
                    zoom,
                }),
                ..RenderOptions::default()
            },
        );
        let equivalent = camera_state(
            &scene(),
            &RenderOptions {
                camera: fixed_camera(CameraProjection::Perspective {
                    vertical_field_of_view_deg: effective,
                    zoom: 1.0,
                }),
                ..RenderOptions::default()
            },
        );
        assert_matrix_close(zoomed.projection, equivalent.projection);
    }

    #[test]
    fn orthographic_vertical_span_and_zoom_share_one_effective_frustum() {
        let zoomed = camera_state(
            &scene(),
            &RenderOptions {
                camera: fixed_camera(CameraProjection::Orthographic {
                    vertical_span: Some(20.0),
                    zoom: 2.0,
                }),
                ..RenderOptions::default()
            },
        );
        let equivalent = camera_state(
            &scene(),
            &RenderOptions {
                camera: fixed_camera(CameraProjection::Orthographic {
                    vertical_span: Some(10.0),
                    zoom: 1.0,
                }),
                ..RenderOptions::default()
            },
        );
        assert_matrix_close(zoomed.projection, equivalent.projection);
    }

    #[test]
    fn output_dimensions_define_projection_aspect() {
        for (width, height) in [(800, 400), (400, 800)] {
            let state = camera_state(
                &scene(),
                &RenderOptions {
                    width,
                    height,
                    camera: fixed_camera(CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    }),
                    ..RenderOptions::default()
                },
            );
            let aspect = width as f32 / height as f32;
            assert!((state.projection.y_axis.y / state.projection.x_axis.x - aspect).abs() < 1e-5);
        }
    }

    #[test]
    fn fixed_camera_supports_derived_and_explicit_clipping() {
        let derived = camera_state(
            &scene(),
            &RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 10.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: None,
                },
                ..RenderOptions::default()
            },
        );
        let generous = camera_state(
            &scene(),
            &RenderOptions {
                camera: fixed_camera(CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                }),
                ..RenderOptions::default()
            },
        );
        assert!(derived.projection.is_finite());
        assert_matrix_close(derived.projection, generous.projection);

        let clipped = camera_state(
            &scene(),
            &RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 10.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: Some(crate::ClipPlanes {
                        near: 8.0,
                        far: 10.0,
                    }),
                },
                ..RenderOptions::default()
            },
        );
        assert_ne!(derived.projection, clipped.projection);

        let outside = camera_state(
            &scene(),
            &RenderOptions {
                camera: RenderCamera::Fixed {
                    position: [0.0, 0.0, 10.0],
                    target: [0.0, 0.0, 0.0],
                    up: [0.0, 1.0, 0.0],
                    projection: CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    clipping: Some(crate::ClipPlanes {
                        near: 0.1,
                        far: 1.0,
                    }),
                },
                ..RenderOptions::default()
            },
        );
        assert_ne!(derived.projection, outside.projection);
    }

    /// A floor and a side wall 40 units long: from a camera standing in the
    /// channel, half of each quad's vertices lie behind the camera plane and
    /// the nearest vertex in front is about 20 units away, so every visible
    /// triangle crosses the camera plane.
    fn channel_scene() -> glb::Scene {
        let mut scene = cube_scene();
        let primitive = &mut scene.meshes[0].primitives[0];
        primitive.positions = vec![
            -1.0, 0.0, 20.0, 1.0, 0.0, 20.0, 1.0, 0.0, -20.0, -1.0, 0.0, -20.0, // floor
            -1.0, 0.0, 20.0, -1.0, 0.0, -20.0, -1.0, 2.0, -20.0, -1.0, 2.0, 20.0, // wall
        ];
        primitive.normals = [[0.0, 1.0, 0.0]; 4]
            .into_iter()
            .chain([[1.0, 0.0, 0.0]; 4])
            .flatten()
            .collect();
        primitive.indices = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        scene.bounds = Some(([-1.0, 0.0, -20.0], [1.0, 2.0, 20.0]));
        scene
    }

    fn channel_camera(clipping: Option<crate::ClipPlanes>) -> RenderCamera {
        RenderCamera::Fixed {
            position: [0.2, 0.6, 0.0],
            target: [0.2, 0.3, -3.0],
            up: [0.0, 1.0, 0.0],
            projection: CameraProjection::Perspective {
                vertical_field_of_view_deg: 60.0,
                zoom: 1.0,
            },
            clipping,
        }
    }

    /// Tau's viewer near plane for this pose: the camera is inside the bounds,
    /// so its near is 1% of the target distance.
    const CHANNEL_VIEWER_CLIPPING: crate::ClipPlanes = crate::ClipPlanes {
        near: 0.03,
        far: 41.0,
    };

    #[test]
    fn explicit_near_stands_when_geometry_reaches_the_camera_plane() {
        let scene = channel_scene();
        let state = camera_state(
            &scene,
            &RenderOptions {
                camera: channel_camera(Some(CHANNEL_VIEWER_CLIPPING)),
                ..RenderOptions::default()
            },
        );
        let eye = Vec3::new(0.2, 0.6, 0.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::new(0.2, 0.3, -3.0), Vec3::Y);
        let derived = position_clip_planes(
            &mut glb::UniquePositions::new(&scene),
            &RenderOptions::default(),
            view,
            3.0,
        );
        // The vertex-derived near plane passes most of the visible floor.
        assert!(derived.0 > 9.0, "derived near {}", derived.0);
        let aspect = RenderOptions::default().width as f32 / RenderOptions::default().height as f32;
        let expected = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            aspect,
            CHANNEL_VIEWER_CLIPPING.near,
            CHANNEL_VIEWER_CLIPPING.far.min(derived.1),
        );
        assert_eq!(
            state.projection.to_cols_array().map(f32::to_bits),
            expected.to_cols_array().map(f32::to_bits)
        );
    }

    #[test]
    fn camera_inside_the_bounds_keeps_triangles_that_cross_the_camera_plane() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let options = |clipping, ao| RenderOptions {
            width: 256,
            height: 192,
            lines: false,
            background: Some([1.0; 4]),
            camera: channel_camera(clipping),
            ao,
            ..RenderOptions::default()
        };
        let ao = Some(crate::AmbientOcclusion {
            radius_pixels: Some(24.0),
            intensity: 3.0,
            ..crate::AmbientOcclusion::default()
        });
        let derived = render_test_scene(&mut renderer, channel_scene(), options(None, None));
        let clipped = render_test_scene(
            &mut renderer,
            channel_scene(),
            options(Some(CHANNEL_VIEWER_CLIPPING), None),
        );
        let occluded = render_test_scene(
            &mut renderer,
            channel_scene(),
            options(Some(CHANNEL_VIEWER_CLIPPING), ao),
        );
        renderer.destroy();
        let pixel = |rendered: &Rendered, x: u32, y: u32| {
            let offset = ((y * 256 + x) * 4) as usize;
            [
                rendered.rgba[offset],
                rendered.rgba[offset + 1],
                rendered.rgba[offset + 2],
            ]
        };
        let covered = |rendered: &Rendered, y: u32| {
            (0..256)
                .filter(|&x| pixel(rendered, x, y) != [255; 3])
                .count()
        };
        // Bottom row: the floor 0.8 units in front of the camera. The derived
        // near plane (about 10 units) cuts it away; the viewer's near keeps it.
        assert_eq!(covered(&derived, 191), 0);
        assert_eq!(covered(&clipped, 191), 256);
        // Ambient occlusion still darkens the floor-wall crease near the camera.
        let darkened = (96..192)
            .flat_map(|y| (0..128).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let (lit, dark) = (pixel(&clipped, x, y), pixel(&occluded, x, y));
                lit != [255; 3] && (0..3).all(|channel| dark[channel] + 4 <= lit[channel])
            })
            .count();
        assert!(darkened > 500, "AO darkened only {darkened} pixels");
    }

    #[test]
    fn explicit_clipping_is_unchanged_while_geometry_stays_in_front() {
        // Every pose here keeps the subject in front of the camera plane, as a
        // camera outside its bounds does: explicit planes keep the tightened
        // `max(near, derived)` / `min(far, derived)` range, bit for bit.
        for (scene, eye) in [
            (cube_scene(), Vec3::new(4.0, 3.0, 5.0)),
            (asymmetric_scene(), Vec3::new(8.0, 6.0, 10.0)),
            (channel_scene(), Vec3::new(0.0, 1.0, 30.0)),
        ] {
            for planes in [(1e-6, 1e6), (0.1, 100.0), (3.0, 4.0)] {
                for projection in [
                    CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    CameraProjection::Orthographic {
                        vertical_span: Some(4.0),
                        zoom: 1.0,
                    },
                ] {
                    let options = RenderOptions {
                        camera: RenderCamera::Fixed {
                            position: eye.to_array(),
                            target: [0.0; 3],
                            up: [0.0, 1.0, 0.0],
                            projection,
                            clipping: Some(crate::ClipPlanes {
                                near: planes.0,
                                far: planes.1,
                            }),
                        },
                        ..RenderOptions::default()
                    };
                    let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
                    let derived = position_clip_planes(
                        &mut glb::UniquePositions::new(&scene),
                        &options,
                        view,
                        eye.length(),
                    );
                    let tightened = (planes.0.max(derived.0), planes.1.min(derived.1));
                    let (near, far) = if tightened.0 < tightened.1 {
                        tightened
                    } else {
                        planes
                    };
                    let aspect = options.width as f32 / options.height as f32;
                    let expected = match projection {
                        CameraProjection::Perspective { .. } => {
                            glam::camera::rh::proj::directx::perspective(
                                45f32.to_radians(),
                                aspect,
                                near,
                                far,
                            )
                        }
                        CameraProjection::Orthographic { .. } => {
                            glam::camera::rh::proj::directx::orthographic(
                                -2.0 * aspect,
                                2.0 * aspect,
                                -2.0,
                                2.0,
                                near,
                                far,
                            )
                        }
                    };
                    assert_eq!(
                        camera_state(&scene, &options)
                            .projection
                            .to_cols_array()
                            .map(f32::to_bits),
                        expected.to_cols_array().map(f32::to_bits),
                        "eye={eye:?}, planes={planes:?}, projection={projection:?}",
                    );
                }
            }
        }
    }

    #[test]
    fn derived_clipping_handles_bounds_behind_the_camera() {
        let scene = line_scene(&[[[-1.0, -1.0, 1.0], [1.0, 1.0, 2.0]]]);
        let (near, far) = position_clip_planes(
            &mut glb::UniquePositions::new(&scene),
            &RenderOptions::default(),
            Mat4::IDENTITY,
            10.0,
        );
        assert!((near - 0.01).abs() < f32::EPSILON);
        assert_eq!(far, 20.0);
    }

    #[test]
    #[should_panic(expected = "fixed orthographic cameras resolve a vertical span")]
    fn fixed_orthographic_camera_requires_a_resolved_span() {
        camera_state(
            &scene(),
            &RenderOptions {
                camera: fixed_camera(CameraProjection::Orthographic {
                    vertical_span: None,
                    zoom: 1.0,
                }),
                ..RenderOptions::default()
            },
        );
    }

    #[test]
    fn srgb_transfer_covers_linear_and_exponential_segments() {
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert!(srgb_to_linear(0.02) > 0.0);
        assert!(srgb_to_linear(0.5) > srgb_to_linear(0.02));
        assert_eq!(srgb_to_linear(-1.0), 0.0);
        assert_eq!(srgb_to_linear(2.0), 1.0);
    }

    #[test]
    fn line_width_is_measured_in_output_pixels() {
        for (width, height) in [(192, 192), (768, 432), (3072, 1728)] {
            let options = RenderOptions {
                width,
                height,
                line_width: 0.75,
                ..RenderOptions::default()
            };
            assert_eq!(line_width_px(&options), 0.75);
        }
    }

    #[test]
    fn line_raster_width_matches_output_pixels_across_resolutions() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        for size in [192, 768] {
            for width in [0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0] {
                let options = RenderOptions {
                    width: size,
                    height: size,
                    line_width: width,
                    background: Some([1.0; 4]),
                    camera: fixed_camera(CameraProjection::Orthographic {
                        vertical_span: Some(4.0),
                        zoom: 1.0,
                    }),
                    ..RenderOptions::default()
                };
                let rendered = render_test_scene(
                    &mut renderer,
                    line_scene(&[[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]),
                    options,
                );
                let x = size / 2;
                // Black edges draw over the opaque white frame in linear
                // light, as the viewer's do, so the decoded value is one
                // minus the coverage.
                let coverage: f64 = (0..size)
                    .map(|y| {
                        1.0 - f64::from(crate::texture::linear(
                            rendered.rgba[((y * size + x) * 4) as usize],
                            true,
                        ))
                    })
                    .sum();
                assert!((coverage - f64::from(width)).abs() < 0.35);
            }
        }
        renderer.destroy();
    }

    #[test]
    fn line_ends_are_butt_and_hidden_lines_stay_hidden() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let options = RenderOptions {
            width: 256,
            height: 256,
            line_width: 8.0,
            background: Some([1.0; 4]),
            camera: fixed_camera(CameraProjection::Orthographic {
                vertical_span: Some(4.0),
                zoom: 1.0,
            }),
            ..RenderOptions::default()
        };
        let line = render_test_scene(
            &mut renderer,
            line_scene(&[[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]),
            options.clone(),
        );
        // The segment spans pixels 64..192. Like the viewer's edges, it ends
        // flat at the endpoints: no cap reaches the pixels before it.
        let red = |x: u32, y: u32| line.rgba[((y * 256 + x) * 4) as usize];
        assert_eq!(red(63, 128), 255);
        assert_eq!(red(61, 128), 255);
        assert!(red(64, 128) < 50);
        assert!(red(191, 128) < 50);
        assert_eq!(red(192, 128), 255);

        let surface = render_test_scene(&mut renderer, occluded_line_scene(false), options.clone());
        let hidden_line = render_test_scene(&mut renderer, occluded_line_scene(true), options);
        assert_eq!(surface.rgba, hidden_line.rgba);
        renderer.destroy();
    }

    #[test]
    fn broad_fixed_camera_clipping_does_not_reveal_hidden_lines() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let options = RenderOptions {
            width: 256,
            height: 256,
            line_width: 3.0,
            background: Some([1.0; 4]),
            camera: RenderCamera::Fixed {
                position: [0.0, 0.0, 10.0],
                target: [0.0, 0.0, 0.0],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                },
                clipping: Some(crate::ClipPlanes {
                    near: 0.000_001,
                    far: 10_000_000.0,
                }),
            },
            ..RenderOptions::default()
        };
        let surface = render_test_scene(&mut renderer, occluded_line_scene(false), options.clone());
        let hidden_line = render_test_scene(&mut renderer, occluded_line_scene(true), options);
        assert_eq!(surface.rgba, hidden_line.rgba);
        renderer.destroy();
    }

    #[test]
    fn presentation_switches_clip_authored_lines_and_draw_section_caps() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let camera = RenderCamera::Fixed {
            position: [4.0, 3.0, 5.0],
            target: [0.0; 3],
            up: [0.0, 1.0, 0.0],
            projection: CameraProjection::Orthographic {
                vertical_span: Some(4.5),
                zoom: 1.0,
            },
            clipping: Some(crate::ClipPlanes {
                near: 0.1,
                far: 100.0,
            }),
        };
        let sections = crate::Sections {
            planes: vec![crate::SectionPlane {
                point: [0.0; 3],
                normal: [1.0, 0.0, 0.0],
            }],
            clip_surfaces: true,
            clip_lines: true,
        };
        let options = RenderOptions {
            width: 256,
            height: 256,
            background: Some([1.0; 4]),
            camera,
            sections: Some(sections.clone()),
            ..RenderOptions::default()
        };
        let cut = render_test_scene(&mut renderer, cube_scene(), options.clone());
        assert!(
            cut.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] < 240)
        );
        let open_chain = |rendered: &Rendered| {
            rendered
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[0] > 180 && pixel[1] < 40 && pixel[2] < 100)
                .count()
        };
        assert_eq!(open_chain(&cut), 0);
        // Without its +z face the cube is open where the plane crosses it: the
        // cut is stroked as an open chain instead of being refused.
        let mut open_box = cube_scene();
        open_box.meshes[0].primitives[0].indices.drain(6..12);
        let open = render_test_scene(&mut renderer, open_box, options.clone());
        assert!(open_chain(&open) > 100);

        let blank = render_test_scene(
            &mut renderer,
            cube_scene(),
            RenderOptions {
                surfaces: false,
                lines: false,
                ..options.clone()
            },
        );
        assert!(
            blank
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel == &[255; 4])
        );

        let hidden_surface = render_test_scene(
            &mut renderer,
            cube_scene(),
            RenderOptions {
                visible_primitives: Some(Vec::new()),
                ..options.clone()
            },
        );
        assert_eq!(hidden_surface.rgba, blank.rgba);

        let line = render_test_scene(
            &mut renderer,
            line_scene(&[[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]),
            RenderOptions {
                camera: fixed_camera(CameraProjection::Orthographic {
                    vertical_span: Some(4.0),
                    zoom: 1.0,
                }),
                ..options.clone()
            },
        );
        let dark = |x: u32| line.rgba[((128 * 256 + x) * 4) as usize] < 200;
        assert!(!dark(96));
        assert!(dark(160));

        let surface_only = render_test_scene(
            &mut renderer,
            line_scene(&[[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]),
            RenderOptions {
                camera: fixed_camera(CameraProjection::Orthographic {
                    vertical_span: Some(4.0),
                    zoom: 1.0,
                }),
                sections: Some(crate::Sections {
                    clip_lines: false,
                    ..sections.clone()
                }),
                ..options.clone()
            },
        );
        let surface_only_dark = |x: u32| surface_only.rgba[((128 * 256 + x) * 4) as usize] < 200;
        assert!(surface_only_dark(96));
        assert!(surface_only_dark(160));

        let uncut_cube = render_test_scene(
            &mut renderer,
            cube_scene(),
            RenderOptions {
                sections: Some(crate::Sections {
                    clip_surfaces: false,
                    ..sections
                }),
                ..options.clone()
            },
        );
        let whole_cube = render_test_scene(
            &mut renderer,
            cube_scene(),
            RenderOptions {
                sections: None,
                ..options.clone()
            },
        );
        assert_eq!(uncut_cube.rgba, whole_cube.rgba);

        let hidden_line = render_test_scene(
            &mut renderer,
            line_scene(&[[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]),
            RenderOptions {
                width: 256,
                height: 256,
                background: Some([1.0; 4]),
                camera: fixed_camera(CameraProjection::Orthographic {
                    vertical_span: Some(4.0),
                    zoom: 1.0,
                }),
                visible_primitives: Some(Vec::new()),
                ..RenderOptions::default()
            },
        );
        assert!(
            hidden_line
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel == &[255; 4])
        );
        renderer.destroy();
    }

    #[test]
    fn multiple_section_plane_order_does_not_change_pixels() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let planes = vec![
            crate::SectionPlane {
                point: [0.0; 3],
                normal: [1.0, 0.0, 0.0],
            },
            crate::SectionPlane {
                point: [0.0; 3],
                normal: [0.0, 1.0, 0.0],
            },
        ];
        let render = |renderer: &mut Renderer, planes| {
            render_test_scene(
                renderer,
                cube_scene(),
                RenderOptions {
                    width: 256,
                    height: 256,
                    background: Some([1.0; 4]),
                    camera: RenderCamera::Fixed {
                        position: [4.0, 3.0, 5.0],
                        target: [0.0; 3],
                        up: [0.0, 1.0, 0.0],
                        projection: CameraProjection::Orthographic {
                            vertical_span: Some(4.5),
                            zoom: 1.0,
                        },
                        clipping: None,
                    },
                    sections: Some(crate::Sections {
                        planes,
                        clip_surfaces: true,
                        clip_lines: true,
                    }),
                    ..RenderOptions::default()
                },
            )
        };
        let forward = render(&mut renderer, planes.clone());
        let reverse = render(&mut renderer, planes.into_iter().rev().collect());
        assert_eq!(forward.rgba, reverse.rgba);
        renderer.destroy();
    }

    #[test]
    fn seven_and_eight_section_planes_reach_the_shader() {
        // Q6 grew the uniform's plane array from six to eight. Each plane cuts
        // one cube corner; the list is ordered by how much the corner faces the
        // camera, so the seventh and eighth cuts are the two most visible ones
        // and a slot that never reached the shader would leave their renders
        // identical to the six-plane one.
        const CORNERS: [[f32; 3]; MAX_SECTION_PLANES] = [
            [-1.0, -1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [1.0, -1.0, -1.0],
            [-1.0, -1.0, 1.0],
            [1.0, 1.0, -1.0],
            [-1.0, 1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
        ];
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let render = |renderer: &mut Renderer, count: usize| {
            render_test_scene(
                renderer,
                cube_scene(),
                RenderOptions {
                    width: 256,
                    height: 256,
                    background: Some([1.0; 4]),
                    camera: RenderCamera::Fixed {
                        position: [4.0, 3.0, 5.0],
                        target: [0.0; 3],
                        up: [0.0, 1.0, 0.0],
                        projection: CameraProjection::Orthographic {
                            vertical_span: Some(4.5),
                            zoom: 1.0,
                        },
                        clipping: None,
                    },
                    sections: Some(crate::Sections {
                        planes: CORNERS[..count]
                            .iter()
                            .map(|corner| crate::SectionPlane {
                                point: corner.map(|axis| axis * 0.6),
                                normal: corner.map(|axis| -axis),
                            })
                            .collect(),
                        clip_surfaces: true,
                        clip_lines: true,
                    }),
                    ..RenderOptions::default()
                },
            )
            .rgba
        };
        let six = render(&mut renderer, 6);
        let seven = render(&mut renderer, 7);
        let eight = render(&mut renderer, MAX_SECTION_PLANES);
        assert_ne!(seven, six, "the seventh plane must change pixels");
        assert_ne!(eight, seven, "the eighth plane must change pixels");
        assert_eq!(render(&mut renderer, MAX_SECTION_PLANES), eight);
        renderer.destroy();
    }

    #[test]
    fn fixed_camera_lines_trim_at_the_near_plane() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let options = RenderOptions {
            width: 256,
            height: 256,
            background: Some([1.0; 4]),
            camera: RenderCamera::Fixed {
                position: [0.0, 0.0, 2.0],
                target: [0.0, 0.0, 0.0],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 60.0,
                    zoom: 1.0,
                },
                clipping: Some(crate::ClipPlanes {
                    near: 1.0,
                    far: 10.0,
                }),
            },
            ..RenderOptions::default()
        };
        let visible = [[[-0.8, -0.5, 0.0], [0.8, -0.5, 0.0]]];
        let crossing = [
            [[-0.8, -0.5, 0.0], [0.8, -0.5, 0.0]],
            [[-0.8, 0.0, 0.0], [0.8, 0.0, 1.5]],
        ];
        let behind = [
            [[-0.8, -0.5, 0.0], [0.8, -0.5, 0.0]],
            [[-0.8, 0.0, 0.0], [0.8, 0.0, 1.5]],
            [[-0.8, 0.5, 1.5], [0.8, 0.5, 1.5]],
        ];
        let visible = render_test_scene(&mut renderer, line_scene(&visible), options.clone());
        let crossing = render_test_scene(&mut renderer, line_scene(&crossing), options.clone());
        let behind = render_test_scene(&mut renderer, line_scene(&behind), options);
        assert_ne!(visible.rgba, crossing.rgba);
        assert_eq!(crossing.rgba, behind.rgba);
        renderer.destroy();
    }

    #[test]
    fn counters_report_per_call_deltas() {
        let start = Counters {
            device_requests: 1,
            pipeline_sets: 2,
            presentation_builds: 3,
            scene_uploads: 4,
            target_allocations: 5,
        };
        let end = Counters {
            device_requests: 1,
            pipeline_sets: 3,
            presentation_builds: 4,
            scene_uploads: 5,
            target_allocations: 7,
        };
        let delta = end.since(start);
        assert_eq!(delta.device_requests, 0);
        assert_eq!(delta.pipeline_sets, 1);
        assert_eq!(delta.presentation_builds, 1);
        assert_eq!(delta.scene_uploads, 1);
        assert_eq!(delta.target_allocations, 2);
    }

    #[test]
    fn gpu_failures_keep_stable_context() {
        assert!(matches!(
            adapter_error(wgpu::RequestAdapterError::EnvNotSet),
            RenderError::AdapterUnavailable(_)
        ));
        assert!(
            poll_error(wgpu::PollError::Timeout)
                .to_string()
                .starts_with("gpu: poll:")
        );
        assert!(
            map_error(wgpu::BufferAsyncError, None)
                .to_string()
                .starts_with("gpu: map_async:")
        );

        let adapter = pollster::block_on(request_adapter(wgpu::PowerPreference::HighPerformance))
            .expect("adapter");
        let unsupported = (wgpu::Features::all() - adapter.features())
            .iter()
            .next()
            .expect("at least one unsupported feature");
        let request_error = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("intentional unsupported-feature request"),
            required_features: unsupported,
            ..Default::default()
        }))
        .unwrap_err();
        assert!(
            request_device_error(request_error)
                .to_string()
                .starts_with("gpu: request_device:")
        );

        let (device, _) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("device");
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("unmapped range error"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let range_error = buffer.slice(..).get_mapped_range().unwrap_err();
        assert!(
            mapped_range_error(range_error)
                .to_string()
                .starts_with("gpu: mapped range:")
        );
    }

    #[test]
    fn device_loss_notes_every_reason_except_explicit_destroy() {
        let lost = AtomicBool::new(false);
        let captured = Mutex::new(None);
        note_device_lost(
            &lost,
            &captured,
            wgpu::DeviceLostReason::Destroyed,
            "disposed",
        );
        assert!(!lost.load(Ordering::Acquire));
        assert!(captured.lock().unwrap().is_none());
        note_device_lost(
            &lost,
            &captured,
            wgpu::DeviceLostReason::Unknown,
            "driver cause",
        );
        assert!(lost.load(Ordering::Acquire));
        let message = captured.lock().unwrap().take().unwrap();
        assert!(message.contains("driver cause"));
        assert!(
            map_error(wgpu::BufferAsyncError, Some(RenderError::Gpu(message)))
                .to_string()
                .contains("driver cause")
        );
    }

    #[test]
    fn scene_buffers_upload_once_per_device_generation() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let mut handle = Scene::new(scene());

        renderer.ensure_uploaded(&mut handle).expect("first upload");
        renderer
            .ensure_uploaded(&mut handle)
            .expect("cached upload");
        assert_eq!(renderer.counters.scene_uploads, 1);

        // A recreated device invalidates the buffers: the same handle
        // re-uploads lazily on next use.
        note_device_lost(
            &renderer.lost,
            &renderer.uncaptured,
            wgpu::DeviceLostReason::Unknown,
            "retired device",
        );
        pollster::block_on(renderer.recover_if_lost()).expect("recreate");
        assert!(renderer.take_uncaptured().is_ok());
        renderer.ensure_uploaded(&mut handle).expect("re-upload");
        assert_eq!(renderer.counters.scene_uploads, 2);
        renderer.destroy();
    }

    #[test]
    fn finish_view_retains_the_device_cause_of_a_mapping_failure() {
        let renderer = pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
            .expect("renderer");
        for cause in [None, Some("driver removed the device")] {
            *renderer.uncaptured.lock().unwrap() = cause.map(str::to_owned);
            let (sender, receiver) = futures_channel::oneshot::channel();
            sender.send(Err(wgpu::BufferAsyncError)).unwrap();
            let view = InFlightView {
                #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
                probe: None,
                buffer: Arc::new(Readback(renderer.state.device.create_buffer(
                    &wgpu::BufferDescriptor {
                        label: Some("failed map"),
                        size: 256,
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    },
                ))),
                receiver,
                submission: renderer.state.queue.submit([]),
                height: 1,
                unpadded_bytes_per_row: 256,
                padded_bytes_per_row: 256,
                opaque_background: false,
            };
            let error = renderer
                .finish_view_blocking(view)
                .err()
                .expect("mapping failed");
            assert!(error.to_string().contains(cause.unwrap_or("map_async")));
            assert!(renderer.take_uncaptured().is_ok());
        }
    }

    #[test]
    fn finish_view_reports_the_failed_submission_rather_than_the_poll_symptom() {
        let renderer = pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
            .expect("renderer");
        let device = &renderer.state.device;
        let source = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("destroyed source"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(&source, 0, &readback, 0, 256);
        let commands = encoder.finish();
        // Destroying a referenced buffer makes the submission fail validation:
        // wgpu reports it through the uncaptured handler and never advances the
        // successful-submission index, so the wait alone would only say so.
        source.destroy();
        let submission = renderer.state.queue.submit(Some(commands));
        let (_sender, receiver) = futures_channel::oneshot::channel();
        let view = InFlightView {
            #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
            probe: None,
            buffer: Arc::new(Readback(readback)),
            receiver,
            submission,
            height: 1,
            unpadded_bytes_per_row: 256,
            padded_bytes_per_row: 256,
            opaque_background: false,
        };

        let error = renderer
            .finish_view_blocking(view)
            .err()
            .expect("a failed submission must not read back");
        assert!(matches!(&error, RenderError::Gpu(message) if message.contains("destroyed")));
        // The cause is drained; a later poll symptom is reported as itself.
        assert!(renderer.take_uncaptured().is_ok());
        renderer.destroy();
    }

    #[test]
    fn finish_view_reports_the_poll_symptom_when_no_cause_was_captured() {
        let renderer = pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
            .expect("renderer");
        let device = &renderer.state.device;
        let source = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("destroyed source"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(&source, 0, &readback, 0, 256);
        let commands = encoder.finish();
        source.destroy();
        let submission = renderer.state.queue.submit(Some(commands));
        // Another consumer drained the cause first: the wait's own error is
        // all that is left to report, and it must still be a `gpu: poll:` one.
        assert!(renderer.take_uncaptured().is_err());
        let (_sender, receiver) = futures_channel::oneshot::channel();
        let view = InFlightView {
            #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
            probe: None,
            buffer: Arc::new(Readback(readback)),
            receiver,
            submission,
            height: 1,
            unpadded_bytes_per_row: 256,
            padded_bytes_per_row: 256,
            opaque_background: false,
        };

        let error = renderer
            .finish_view_blocking(view)
            .err()
            .expect("a failed submission must not read back");
        assert!(error.to_string().starts_with("gpu: poll:"), "{error}");
        renderer.destroy();
    }

    #[test]
    fn renderer_surfaces_uncaptured_errors_and_recovers_from_device_loss() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");

        // A buffer usage violation is an uncaptured validation error; the
        // stored message must surface as a deterministic `gpu:` failure.
        let bad = renderer
            .state
            .device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("uncaptured probe"),
                size: 4,
                usage: wgpu::BufferUsages::UNIFORM,
                mapped_at_creation: false,
            });
        bad.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = renderer.state.device.poll(wgpu::PollType::Poll);
        assert!(matches!(
            renderer.take_uncaptured(),
            Err(RenderError::Gpu(_))
        ));
        // The slot is drained: the next check is clean.
        assert!(renderer.take_uncaptured().is_ok());

        // Simulated device loss: the next plan entry rebuilds the device and
        // bumps the generation so stale scene buffers re-upload.
        let generation = renderer.generation;
        renderer.lost.store(true, Ordering::Release);
        pollster::block_on(renderer.recover_if_lost()).expect("recreate");
        assert_eq!(renderer.generation, generation + 1);
        assert_eq!(renderer.counters.device_requests, 2);
        // Without a pending loss the call is a no-op.
        pollster::block_on(renderer.recover_if_lost()).expect("no-op");
        assert_eq!(renderer.counters.device_requests, 2);

        // Explicit destroy is not a loss: the callback ignores Destroyed.
        renderer.destroy();
        let _ = renderer.state.device.poll(wgpu::PollType::Poll);
        assert!(!renderer.lost.load(Ordering::Acquire));
    }

    #[test]
    fn requested_extents_respect_the_initialized_device_limits() {
        let limits = wgpu::Limits {
            max_texture_dimension_2d: 8192,
            max_buffer_size: 256 * 1024 * 1024,
            ..Default::default()
        };
        assert!(validate_target_extent(8192, 8192, &limits).is_ok());
        assert!(
            validate_target_extent(8193, 16, &limits)
                .unwrap_err()
                .to_string()
                .contains("maxTextureDimension2D")
        );
        let small = wgpu::Limits {
            max_buffer_size: 128 * 1024 * 1024,
            ..limits
        };
        assert!(
            validate_target_extent(8192, 8192, &small)
                .unwrap_err()
                .to_string()
                .contains("maxBufferSize")
        );
        assert!(validate_target_extent(768, 432, &small).is_ok());
    }

    #[test]
    fn pass_local_targets_are_transient_but_loaded_depth_and_hdr_are_not() {
        // Only the AO depth test is pass-local; every other target is read or
        // loaded by a later pass and keeps its storage.
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        for transparency in [false, true, false, true] {
            renderer.ensure_targets(
                320,
                240,
                false,
                Some(0.5),
                transparency,
                EmissionPasses::default(),
            );
            let targets = renderer.state.targets.as_ref().unwrap();
            let transient = |view: &wgpu::TextureView| {
                view.texture()
                    .usage()
                    .contains(wgpu::TextureUsages::TRANSIENT_ATTACHMENT)
            };
            assert!(transient(&targets.ao.as_ref().unwrap().test_depth_view));
            assert!(!transient(&targets.depth_view));
            assert!(!transient(&targets.opaque_view));
            assert!(!transient(&targets.display_view));
            assert_eq!(targets.composite_view.is_some(), transparency);
            assert_eq!(targets.display_view.texture().sample_count(), 1);
            assert_eq!(targets.depth_view.texture().sample_count(), 1);
            assert_eq!(targets.depth_view.texture().format(), DEPTH_FORMAT);
        }
        assert_eq!(renderer.counters.target_allocations, 1);
    }

    #[test]
    fn conditional_targets_follow_visible_surfaces_and_preserve_pixels() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let opaque = cube_scene();
        let expected = render_test_scene(&mut renderer, opaque.clone(), physical_options());
        assert!(
            renderer
                .state
                .targets
                .as_ref()
                .unwrap()
                .composite_view
                .is_none()
        );
        for transmission in [false, true] {
            let mut transparent = opaque.clone();
            let material = &mut transparent.meshes[0].primitives[0].material;
            if transmission {
                material.transmission[0] = 0.8;
            } else {
                material.base_color[3] = 0.4;
                material.alpha_mode = 2.0;
            }
            let actual = render_test_scene(&mut renderer, transparent.clone(), physical_options());
            let targets = renderer.state.targets.as_ref().unwrap();
            assert!(targets.composite_view.is_some());
            assert_eq!(targets.transmission, transmission);
            let mut cold =
                pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                    .expect("cold renderer");
            assert_eq!(
                actual.rgba,
                render_test_scene(&mut cold, transparent.clone(), physical_options()).rgba
            );
            let hidden = RenderOptions {
                surfaces: false,
                ..physical_options()
            };
            render_test_scene(&mut renderer, transparent, hidden);
            let targets = renderer.state.targets.as_ref().unwrap();
            assert!(targets.composite_view.is_none());
            assert!(!targets.transmission);
            assert_eq!(
                expected.rgba,
                render_test_scene(&mut renderer, opaque.clone(), physical_options()).rgba
            );
        }
    }

    #[test]
    fn ao_without_opaque_surfaces_skips_its_targets_and_preserves_pixels() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let mut transparent = cube_scene();
        let material = &mut transparent.meshes[0].primitives[0].material;
        material.base_color[3] = 0.4;
        material.alpha_mode = 2.0;
        for (scene, surfaces, lines) in [
            (cube_scene(), false, true),
            (transparent.clone(), true, false),
        ] {
            let options = RenderOptions {
                surfaces,
                lines,
                ..physical_options()
            };
            assert!(options.ao.is_some());
            let with_ao = render_test_scene(&mut renderer, scene.clone(), options.clone());
            assert!(renderer.state.targets.as_ref().unwrap().ao.is_none());
            let without_ao = render_test_scene(
                &mut renderer,
                scene,
                RenderOptions {
                    ao: None,
                    ..options
                },
            );
            assert_eq!(with_ao.rgba, without_ao.rgba);
        }
    }

    #[test]
    fn overlapping_readbacks_survive_resize_and_only_allocate_when_busy() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let mut scene = Scene::new(cube_scene());
        let options = physical_options();
        let presentation = renderer
            .prepare_presentation(&scene.parsed, &options)
            .expect("presentation");
        let make_entry = |options: RenderOptions| PlanEntry {
            id: "overlap".into(),
            format: ImageFormat::Raw,
            prepared: crate::capture_overlay::prepare_view(&scene.parsed, &options)
                .expect("camera"),
            options,
        };
        let entry = make_entry(options.clone());
        let resized = make_entry(RenderOptions {
            width: 127,
            height: 85,
            ..options
        });
        let buffers = renderer.ensure_uploaded(&mut scene).expect("upload");
        let first = renderer
            .begin_view(buffers, &presentation, &entry)
            .expect("first");
        assert_eq!(renderer.state.targets.as_ref().unwrap().readback.len(), 1);
        let second = renderer
            .begin_view(buffers, &presentation, &entry)
            .expect("second");
        assert_eq!(renderer.state.targets.as_ref().unwrap().readback.len(), 2);
        assert!(!Arc::ptr_eq(&first.buffer, &second.buffer));
        let expected = renderer.finish_view_blocking(first).expect("first pixels");
        let third = renderer
            .begin_view(buffers, &presentation, &resized)
            .expect("resize");
        assert_eq!(renderer.state.targets.as_ref().unwrap().readback.len(), 1);
        assert_eq!(
            expected.rgba,
            renderer
                .finish_view_blocking(second)
                .expect("retired pixels")
                .rgba
        );
        let resized_pixels = renderer
            .finish_view_blocking(third)
            .expect("resized pixels");
        assert_eq!((resized_pixels.width, resized_pixels.height), (127, 85));
        let fourth = renderer
            .begin_view(buffers, &presentation, &resized)
            .expect("reuse");
        assert_eq!(renderer.state.targets.as_ref().unwrap().readback.len(), 1);
        assert_eq!(
            resized_pixels.rgba,
            renderer
                .finish_view_blocking(fourth)
                .expect("reused pixels")
                .rgba
        );
        renderer.take_uncaptured().expect("validation");
    }

    #[cfg(feature = "bench")]
    #[test]
    fn opaque_single_targets_do_not_reserve_transparency_or_overlap_storage() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        renderer.ensure_targets(768, 432, false, None, false, EmissionPasses::default());
        let ledger = profile::ledger(renderer.state.targets.as_ref().expect("targets"));
        assert_eq!(
            ledger["readbackBytes"].as_array().unwrap().len(),
            1,
            "a single view has no overlapping readback"
        );
        assert!(
            !ledger["textures"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["label"] == "composite HDR"),
            "opaque output resolves directly into opaque HDR"
        );
    }

    #[cfg(feature = "bench")]
    #[test]
    fn ledger_counts_every_ao_target_at_its_extent() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");
        let ao_targets = |ledger: &serde_json::Value| -> Vec<(String, u64, u64, String)> {
            ledger["textures"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| t["label"].as_str().unwrap().starts_with("AO "))
                .map(|t| {
                    (
                        t["label"].as_str().unwrap().to_owned(),
                        t["width"].as_u64().unwrap(),
                        t["height"].as_u64().unwrap(),
                        t["format"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        };

        renderer.ensure_targets(768, 433, false, Some(0.5), false, EmissionPasses::default());
        let ledger = profile::ledger(renderer.state.targets.as_ref().expect("targets"));
        let expected = [
            ("AO view depth", 768, 433, "R32Float"),
            ("AO view normal", 768, 433, "Rg8Unorm"),
            ("AO test depth", 768, 433, "Depth32Float"),
            ("AO estimate", 384, 217, "Rgba8Unorm"),
            ("AO denoise", 384, 217, "Rgba8Unorm"),
            ("AO visibility", 768, 433, "Rgba8Unorm"),
        ]
        .map(|(label, width, height, format)| (label.to_owned(), width, height, format.to_owned()));
        assert_eq!(ao_targets(&ledger), expected);
        let textures = ledger["textures"].as_array().unwrap();
        assert_eq!(
            ledger["textureBytes"].as_u64().unwrap(),
            textures
                .iter()
                .map(|t| t["logicalBytes"].as_u64().unwrap())
                .sum::<u64>(),
            "the AO targets count toward the texture total"
        );
        let normal = textures
            .iter()
            .find(|t| t["label"] == "AO view normal")
            .unwrap();
        assert_eq!(normal["logicalBytes"], 768 * 433 * 2);

        renderer.ensure_targets(768, 433, false, None, false, EmissionPasses::default());
        let ledger = profile::ledger(renderer.state.targets.as_ref().expect("targets"));
        assert!(
            ao_targets(&ledger).is_empty(),
            "AO off allocates no AO target"
        );
    }

    #[test]
    fn pipeline_and_target_caches_reuse_and_evict() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("renderer");

        let first = renderer.ensure_pipelines(
            2.0,
            true,
            ShaderFeatures::default(),
            EmissionPasses::default(),
        );
        assert_eq!(
            renderer.ensure_pipelines(
                2.0,
                true,
                ShaderFeatures::default(),
                EmissionPasses::default()
            ),
            first
        );
        assert_eq!(renderer.counters.pipeline_sets, 1);
        assert_ne!(
            renderer.ensure_pipelines(
                2.0,
                false,
                ShaderFeatures::default(),
                EmissionPasses::default()
            ),
            first
        );
        let second = renderer.ensure_pipelines(
            4.0,
            true,
            ShaderFeatures::default(),
            EmissionPasses::default(),
        );
        assert_ne!(first, second);
        assert_eq!(renderer.counters.pipeline_sets, 3);
        let extras = ShaderFeatures {
            anisotropy_sheen: true,
            ..ShaderFeatures::default()
        };
        let active = renderer.ensure_pipelines(2.0, true, extras, EmissionPasses::default());
        assert_ne!(active, first);
        assert_eq!(
            renderer.ensure_pipelines(2.0, true, extras, EmissionPasses::default()),
            active
        );
        assert_eq!(
            renderer.ensure_pipelines(
                2.0,
                true,
                ShaderFeatures::default(),
                EmissionPasses::default()
            ),
            first
        );
        assert_eq!(renderer.counters.pipeline_sets, 4);

        // Fill past the cap: the oldest entry is evicted, the cache stays bounded.
        for width in 0..MAX_CACHED_PIPELINE_PAIRS as u32 {
            renderer.ensure_pipelines(
                8.0 + width as f32,
                true,
                ShaderFeatures::default(),
                EmissionPasses::default(),
            );
        }
        assert_eq!(renderer.state.pipelines.len(), MAX_CACHED_PIPELINE_PAIRS);
        assert!(
            !renderer
                .state
                .pipelines
                .iter()
                .any(|(key, _)| *key == u64::from(2.0f32.to_bits() << 1 | 1))
        );

        renderer.ensure_targets(320, 240, false, None, false, EmissionPasses::default());
        assert_eq!(renderer.counters.target_allocations, 1);
        renderer.ensure_targets(320, 240, false, None, false, EmissionPasses::default());
        assert_eq!(renderer.counters.target_allocations, 1);
        renderer.ensure_targets(640, 480, false, None, false, EmissionPasses::default());
        assert_eq!(renderer.counters.target_allocations, 2);
        // The retention guard keeps ordinary sizes and evicts oversized ones.
        renderer.trim_targets();
        assert!(renderer.state.targets.is_some());
        renderer.ensure_targets(4096, 4096, false, None, false, EmissionPasses::default());
        renderer.trim_targets();
        assert!(renderer.state.targets.is_none());
        // Nothing retained: trimming again is a no-op.
        renderer.trim_targets();
        assert!(renderer.state.targets.is_none());

        renderer.ensure_targets(640, 480, false, None, false, EmissionPasses::default());
        let targets = renderer.state.targets.as_ref().expect("targets");
        assert_eq!(targets.readback.len(), 1);
        assert_eq!(targets.unpadded_bytes_per_row, 640 * 4);
        assert_eq!(
            targets.padded_bytes_per_row % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT,
            0
        );
        renderer.ensure_targets(640, 480, false, Some(0.5), false, EmissionPasses::default());
        assert!(
            renderer
                .state
                .targets
                .as_ref()
                .expect("AO targets")
                .ao
                .is_some()
        );
        assert_eq!(renderer.counters.target_allocations, 5);
        renderer.ensure_targets(640, 480, false, Some(0.5), false, EmissionPasses::default());
        assert_eq!(renderer.counters.target_allocations, 5);
        // A new AO resolution scale is a new estimate extent.
        renderer.ensure_targets(640, 480, false, Some(1.0), false, EmissionPasses::default());
        assert_eq!(renderer.counters.target_allocations, 6);
        assert_eq!(
            renderer
                .state
                .targets
                .as_ref()
                .expect("AO targets")
                .ao
                .as_ref()
                .expect("AO")
                .extent,
            (640, 480)
        );
        renderer.ensure_ao_pipelines(0);
        let pipeline_sets = renderer.counters.pipeline_sets;
        renderer.ensure_ao_pipelines(0);
        assert_eq!(renderer.counters.pipeline_sets, pipeline_sets);
    }

    fn ground_options(ground: Option<crate::GroundOptions>, background: bool) -> RenderOptions {
        let dark = [
            ([0x19_u8, 0x19, 0x1c], 0.0_f32),
            ([0x1d, 0x1e, 0x21], 0.3),
            ([0x2b, 0x2c, 0x31], 0.78),
            ([0x2f, 0x30, 0x35], 1.0),
        ];
        RenderOptions {
            width: 240,
            height: 160,
            lines: false,
            camera: RenderCamera::Fixed {
                position: [4.0, 3.0, 5.0],
                target: [0.0, -0.5, 0.0],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                },
                clipping: None,
            },
            background_gradient: background.then(|| crate::BackgroundGradient {
                angle: 180.0,
                stops: dark
                    .iter()
                    .map(|(rgb, offset)| {
                        let [r, g, b] = rgb.map(|channel: u8| f32::from(channel) / 255.0);
                        ([r, g, b, 1.0], *offset)
                    })
                    .collect(),
            }),
            ground,
            ..RenderOptions::default()
        }
    }

    /// The viewer's floor without its occlusion, so the model keeps its pixels.
    fn floor_only() -> crate::GroundOptions {
        crate::GroundOptions {
            occlusion: None,
            ..crate::GroundOptions::default()
        }
    }

    fn pixels(rendered: &Rendered) -> &[[u8; 4]] {
        rendered.rgba.as_chunks::<4>().0
    }

    #[test]
    fn the_ground_draws_under_the_model_and_fades_out_below_the_horizon() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let render = |renderer: &mut Renderer, options| {
            render_test_scene(renderer, cube_with_edges(false), options)
        };
        let plain = render(&mut renderer, ground_options(None, true));
        let coverage = render(&mut renderer, ground_options(None, false));
        let shadowed = crate::GroundOptions {
            light: None,
            ..floor_only()
        };
        let grounded = render(&mut renderer, ground_options(Some(shadowed), true));
        let width = plain.width as usize;
        let (mut darker, mut floor, mut moved, mut model) = (0, 0, 0, 0);
        for (index, ((plain, grounded), covered)) in pixels(&plain)
            .iter()
            .zip(pixels(&grounded))
            .zip(pixels(&coverage))
            .enumerate()
        {
            if covered[3] == 255 {
                // The floor draws over the frame depth-tested against the
                // surfaces, as the viewer's overlay does, so only a
                // silhouette pixel by the floor moves, and by little.
                model += 1;
                moved += usize::from(plain != grounded);
                assert!(
                    plain.iter().zip(grounded).all(|(a, b)| a.abs_diff(*b) <= 2),
                    "the model keeps pixel {index}: {plain:?} {grounded:?}"
                );
            } else if index / width < 20 {
                // The top rows look over the floor's far edge.
                assert_eq!(plain, grounded, "the sky keeps pixel {index}");
            } else if covered[3] == 0 {
                floor += 1;
                darker += usize::from(plain[1] > grounded[1].saturating_add(4));
                // One step of dither either way at most, where nothing shades.
                assert!(grounded[1] <= plain[1].saturating_add(2), "pixel {index}");
            }
        }
        assert!(
            darker > 200 && darker < floor / 2,
            "{darker} of {floor} floor pixels darken"
        );
        assert!(moved * 20 <= model, "{moved} of {model} model pixels move");

        // The dark scheme's floor light brightens the floor beyond the shadow.
        let lit = render(&mut renderer, ground_options(Some(floor_only()), true));
        let corner = width * (plain.height as usize - 3) + 3;
        assert!(pixels(&lit)[corner][2] > pixels(&plain)[corner][2]);

        // Below the floor's plane the floor is faded out entirely.
        let mut below = ground_options(Some(floor_only()), true);
        let mut beneath = ground_options(None, true);
        for options in [&mut below, &mut beneath] {
            options.camera = RenderCamera::Fixed {
                position: [4.0, -3.0, 5.0],
                target: [0.0, 0.0, 0.0],
                up: [0.0, 1.0, 0.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 45.0,
                    zoom: 1.0,
                },
                clipping: None,
            };
        }
        assert_eq!(
            render(&mut renderer, below).rgba,
            render(&mut renderer, beneath).rgba
        );
    }

    /// The viewer's floor light, mixed over its backdrop in display sRGB and
    /// handed to the linear frame by luminance, reproduced in f64 per pixel.
    #[test]
    fn the_floor_light_matches_the_viewers_composite_per_pixel() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let ground = crate::GroundOptions {
            shadow: None,
            contact: None,
            ..floor_only()
        };
        let options = ground_options(Some(ground), true);
        let scene = cube_with_edges(false);
        let coverage = render_test_scene(
            &mut renderer,
            cube_with_edges(false),
            ground_options(None, false),
        );
        let shown = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        let plan = crate::ground::GroundPlan::new(&scene, [&options]);
        let bake = plan.bake(&options).expect("bake");
        let (frame, basis) = (bake.frame, bake.basis);
        let camera = camera_state(&scene, &options);
        let inverse = (camera.projection * camera.view).inverse().as_dmat4();
        let eye = camera.view.inverse().w_axis.truncate().as_dvec3();
        let [across, along, up] = [basis.across, basis.along, basis.up].map(glam::DVec3::from);
        let center = glam::DVec3::from(frame.center_point(&basis));
        let fade = crate::ground::elevation_fade((eye - center).normalize().dot(up), 4.0);
        let light = crate::GroundLight::default();
        let sigma = 1.8 * frame.footprint.max(0.3 * frame.diagonal);
        let lit = [0, 1, 2].map(|channel| f64::from(light.color[channel]));
        let smoothstep = |low: f64, high: f64, value: f64| {
            let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let decode = |value: f64| srgb_to_linear(value as f32);
        let encode = |value: f64| f64::from(crate::section::linear_to_srgb(value as f32));
        let luminance = |rgb: [f64; 3]| 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let stops = [
            ([0x19, 0x19, 0x1c], 0.0),
            ([0x1d, 0x1e, 0x21], 0.3),
            ([0x2b, 0x2c, 0x31], 0.78),
            ([0x2f, 0x30, 0x35], 1.0),
        ];
        let (width, height) = (f64::from(options.width), f64::from(options.height));
        let mut compared = 0;
        for (index, (shown, covered)) in pixels(&shown).iter().zip(pixels(&coverage)).enumerate() {
            let (x, y) = (
                (index % options.width as usize) as f64 + 0.5,
                (index / options.width as usize) as f64 + 0.5,
            );
            let noise = (52.982_918_9 * (x * 0.067_110_56 + y * 0.005_837_15).fract()).fract();
            let mut behind = [0.0; 3];
            for (channel, value) in behind.iter_mut().enumerate() {
                *value = f64::from(stops[0].0[channel]) / 255.0;
                for pair in stops.windows(2) {
                    let t = ((y / height - pair[0].1) / (pair[1].1 - pair[0].1)).clamp(0.0, 1.0);
                    *value += (f64::from(pair[1].0[channel]) / 255.0 - *value) * t;
                }
                *value += (noise - 0.5) / 255.0;
            }
            let ndc = glam::DVec2::new(x / width * 2.0 - 1.0, 1.0 - y / height * 2.0);
            let near = inverse.project_point3(ndc.extend(0.0));
            let far = inverse.project_point3(ndc.extend(1.0));
            let level = frame.floor + 0.00002 * frame.diagonal;
            let t = (level - near.dot(up)) / (far - near).dot(up);
            if covered[3] != 0 || !(0.0..=1.0).contains(&t) {
                continue;
            }
            let point = near + (far - near) * t;
            let local = point - center;
            let coordinates = glam::DVec2::new(local.dot(across), local.dot(along));
            let half = glam::DVec2::from(frame.half_extents);
            let radius = half.x.min(half.y);
            let outside = coordinates.abs() - half + radius;
            let distance = (outside.max(glam::DVec2::ZERO).length()
                + outside.x.max(outside.y).min(0.0)
                - radius)
                .max(0.0);
            let facing = (eye - point).normalize().dot(up).abs();
            let strength = f64::from(light.opacity)
                * (-(distance / sigma).powi(2)).exp()
                * fade
                * smoothstep(0.08, 0.5, facing);
            let target: [f64; 3] = std::array::from_fn(|channel| {
                behind[channel]
                    + (lit[channel] - behind[channel]) * strength
                    + (noise - 0.5) / 255.0
            });
            let behind_linear = behind.map(decode);
            let target_luminance = luminance(target.map(|value| decode(value.clamp(0.0, 1.0))));
            let lit_linear = lit.map(decode);
            let alpha = if target_luminance < luminance(behind_linear) {
                (luminance(behind_linear) - target_luminance) / luminance(behind_linear).max(1e-5)
            } else {
                (target_luminance - luminance(behind_linear))
                    / (luminance(lit_linear) - luminance(behind_linear)).max(1e-5)
            }
            .clamp(0.0, 1.0);
            let color = if target_luminance < luminance(behind_linear) {
                [0.0; 3]
            } else {
                lit_linear
            };
            for channel in 0..3 {
                let linear =
                    behind_linear[channel] + (color[channel] - behind_linear[channel]) * alpha;
                let expected = encode(linear) * 255.0;
                // One step of rounding, and f32 against f64 where a dim
                // backdrop's luminance ratio amplifies it (1.06 measured).
                let error = (f64::from(shown[channel]) - expected).abs();
                assert!(error <= 1.1, "pixel {index} channel {channel}: {error}");
            }
            compared += 1;
        }
        assert!(compared > 10_000, "{compared} floor pixels compared");
    }

    #[test]
    fn the_ground_carries_its_own_coverage_over_transparency() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let plain = render_test_scene(
            &mut renderer,
            cube_with_edges(false),
            ground_options(None, false),
        );
        let grounded = render_test_scene(
            &mut renderer,
            cube_with_edges(false),
            ground_options(Some(floor_only()), false),
        );
        let width = plain.width as usize;
        let mut covered = 0;
        for (index, (plain, grounded)) in pixels(&plain).iter().zip(pixels(&grounded)).enumerate() {
            if plain[3] == 255 {
                assert_eq!(plain, grounded, "the model keeps pixel {index}");
            } else if index / width < 20 {
                assert_eq!(grounded[3], 0, "the sky stays transparent at {index}");
            }
            covered += usize::from(grounded[3] > plain[3]);
        }
        assert!(covered > 1000, "the floor's layers cover {covered} pixels");
    }

    /// The viewer draws its floor as an overlay after FXAA and the edges,
    /// depth-tested against the surfaces: its contact shadow darkens the
    /// outer half of the strokes along the part's floor-side silhouette and
    /// nothing higher up the part, and it covers whatever surface lies behind
    /// it.
    #[test]
    fn the_floor_draws_over_the_edges_and_the_surfaces_behind_it() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut options = ground_options(None, true);
        options.lines = true;
        let bare = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        options.ground = Some(crate::GroundOptions {
            light: None,
            ..floor_only()
        });
        let grounded = render_test_scene(&mut renderer, cube_with_edges(false), options);
        let coverage = render_test_scene(
            &mut renderer,
            cube_with_edges(false),
            ground_options(None, false),
        );
        let width = bare.width as usize;
        let height = bare.height as usize;
        let mut strokes_darkened = 0;
        for x in 0..width {
            let column = |y: usize| y * width + x;
            let Some(lowest) = (0..height)
                .rev()
                .find(|&y| pixels(&coverage)[column(y)][3] == 255)
            else {
                continue;
            };
            for y in 0..height {
                let (bare, grounded) = (pixels(&bare)[column(y)], pixels(&grounded)[column(y)]);
                let sum = |pixel: [u8; 4]| {
                    pixel[..3]
                        .iter()
                        .map(|&channel| u32::from(channel))
                        .sum::<u32>()
                };
                let darkened = sum(grounded) + 12 < sum(bare);
                if pixels(&coverage)[column(y)][3] == 255 {
                    if y + 2 < lowest {
                        assert_eq!(bare, grounded, "the floor stays off model pixel ({x}, {y})");
                    }
                } else if y > lowest && y <= lowest + 2 {
                    strokes_darkened += usize::from(darkened);
                }
            }
        }
        assert!(
            strokes_darkened > 50,
            "{strokes_darkened} stroke pixels under the contact shadow"
        );

        // The floor is depth-tested against the surfaces, not drawn under
        // them: a part sunk through its floor (resting on the origin within
        // `grounded`, cut at mid-height) loses the covered pixels below it.
        let mut options = ground_options(None, true);
        let level = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        options.ground = Some(crate::GroundOptions {
            light: None,
            grounded: 1.0,
            ..floor_only()
        });
        let sunk = render_test_scene(&mut renderer, cube_with_edges(false), options);
        let (mut covered, mut darkened) = (0, 0);
        for ((level, sunk), coverage) in pixels(&level)
            .iter()
            .zip(pixels(&sunk))
            .zip(pixels(&coverage))
        {
            if coverage[3] == 255 {
                covered += 1;
                darkened += usize::from(sunk[1].saturating_add(4) < level[1]);
            }
        }
        assert!(
            darkened > 100 && darkened < covered / 2,
            "{darkened} of {covered} model pixels lie under the floor"
        );
        renderer.destroy();
    }

    #[test]
    fn ground_occlusion_darkens_the_model_near_its_floor_only() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let mut options = ground_options(Some(floor_only()), false);
        options.ao = None;
        let plain = render_test_scene(&mut renderer, cube_with_edges(false), options.clone());
        options.ground = Some(crate::GroundOptions::default());
        let occluded = render_test_scene(&mut renderer, cube_with_edges(false), options);
        let (mut darker, mut brighter) = (0, 0);
        for (plain, occluded) in pixels(&plain).iter().zip(pixels(&occluded)) {
            if plain[3] == 255 {
                darker += usize::from(occluded[1] + 1 < plain[1]);
                brighter += usize::from(occluded[1] > plain[1]);
            }
        }
        assert!(darker > 300, "{darker} model pixels darken near the floor");
        assert_eq!(brighter, 0);
        // Direct light keeps its strength, as the viewer's headlamp does: lit
        // by its lights alone, the model renders as without the occlusion.
        let mut direct = ground_options(Some(floor_only()), false);
        direct.ao = None;
        direct.lighting.ambient = 0.0;
        direct.lighting.environment = false;
        let unoccluded = render_test_scene(&mut renderer, cube_with_edges(false), direct.clone());
        direct.ground = Some(crate::GroundOptions::default());
        assert_eq!(
            render_test_scene(&mut renderer, cube_with_edges(false), direct).rgba,
            unoccluded.rgba
        );
        renderer.destroy();
    }

    #[test]
    fn the_ground_pools_point_and_spot_light_on_the_floor() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let pooled = crate::GroundOptions {
            pool: Some(crate::GroundPool::default()),
            ..floor_only()
        };
        // No point or spot light: nothing pools.
        assert_eq!(
            render_test_scene(
                &mut renderer,
                cube_with_edges(false),
                ground_options(Some(pooled), true)
            )
            .rgba,
            render_test_scene(
                &mut renderer,
                cube_with_edges(false),
                ground_options(Some(floor_only()), true)
            )
            .rgba,
        );
        let (mut brighter, mut darker) = ([0; 2], [0; 2]);
        for (slot, space) in [crate::LightingSpace::World, crate::LightingSpace::View]
            .into_iter()
            .enumerate()
        {
            let lit = |ground| {
                let mut options = ground_options(Some(ground), true);
                options.lighting.space = space;
                let position = if space == crate::LightingSpace::World {
                    [1.6, -0.6, 1.6]
                } else {
                    let camera = camera_state(&cube_with_edges(false), &options);
                    camera
                        .view
                        .transform_point3(Vec3::new(1.6, -0.6, 1.6))
                        .to_array()
                };
                options.lighting.positional = vec![
                    crate::PositionalLight {
                        position,
                        color: [1.0, 0.8, 0.5],
                        intensity: 4.0,
                        spot: None,
                    },
                    crate::PositionalLight {
                        position: [0.0, 0.0, 0.0],
                        color: [1.0; 3],
                        intensity: 4.0,
                        spot: Some(crate::SpotCone {
                            direction: [0.0, 1.0, 0.0],
                            angle_degrees: 30.0,
                            penumbra: 0.5,
                        }),
                    },
                ];
                options
            };
            let plain = render_test_scene(&mut renderer, cube_with_edges(false), lit(floor_only()));
            let pooled = render_test_scene(&mut renderer, cube_with_edges(false), lit(pooled));
            for (plain, pooled) in pixels(&plain).iter().zip(pixels(&pooled)) {
                // FXAA filters the pool with the silhouette, as the viewer's
                // does, so a rare edge pixel may move the other way.
                darker[slot] += usize::from(pooled[0] < plain[0]);
                brighter[slot] += usize::from(pooled[0] > plain[0] + 3);
            }
        }
        assert!(brighter[0] > 500, "{brighter:?}");
        assert!(darker.iter().all(|&count| count <= 8), "{darker:?}");
        assert_eq!(
            brighter[0], brighter[1],
            "view-space lights pool where world-space ones do"
        );
    }

    #[test]
    fn a_ground_plan_bakes_once_per_visible_set_and_skips_sets_that_cast_nothing() {
        let scene = cube_with_edges(false);
        let ground = Some(crate::GroundOptions::default());
        let all = RenderOptions {
            ground,
            ..RenderOptions::default()
        };
        let cube = RenderOptions {
            visible_primitives: Some(vec![crate::PrimitiveRef {
                node_index: 0,
                mesh_index: 0,
                primitive_index: 0,
            }]),
            ..all.clone()
        };
        let edges = RenderOptions {
            visible_primitives: Some(vec![crate::PrimitiveRef {
                node_index: 0,
                mesh_index: 0,
                primitive_index: 1,
            }]),
            ..all.clone()
        };
        let plain = RenderOptions::default();
        let plan = crate::ground::GroundPlan::new(&scene, [&all, &all, &cube, &edges, &plain]);
        let (first, second) = (
            plan.bake(&all).expect("all"),
            plan.bake(&cube).expect("cube"),
        );
        assert_ne!(first.id, second.id, "a visible set bakes on its own");
        assert_eq!(first.caster, second.caster);
        assert!(
            plan.find(&edges).is_some() && plan.bake(&edges).is_none(),
            "lines cast nothing"
        );
        let unground = crate::ground::GroundPlan::new(&scene, [&plain]);
        assert!(
            unground.find(&plain).is_none(),
            "a view without a ground bakes nothing"
        );
        let hidden = RenderOptions {
            surfaces: false,
            ..all
        };
        assert!(
            crate::ground::GroundPlan::new(&scene, [&hidden])
                .bake(&hidden)
                .is_none()
        );
    }

    #[test]
    fn a_ground_with_every_layer_off_leaves_the_backdrop_undithered() {
        let mut renderer =
            pollster::block_on(Renderer::new(wgpu::PowerPreference::HighPerformance)).expect("GPU");
        let off = crate::GroundOptions {
            shadow: None,
            contact: None,
            light: None,
            ..floor_only()
        };
        let plain = render_test_scene(&mut renderer, cube_scene(), ground_options(None, true));
        let floor = render_test_scene(&mut renderer, cube_scene(), ground_options(Some(off), true));
        assert_eq!(pixels(&floor), pixels(&plain));
    }

    #[test]
    fn the_ground_keeps_mirrored_winding_skips_flat_casters_and_fades_by_projection() {
        let options = RenderOptions {
            ground: Some(crate::GroundOptions::default()),
            ..RenderOptions::default()
        };
        // The cube is centred on the origin: a face's winding faces out when
        // its normal points away from the origin.
        let outward = |caster: &crate::ground::Caster| -> Vec<bool> {
            let point = |index: u32| {
                let at = index as usize * 3;
                Vec3::from_slice(&caster.positions[at..at + 3])
            };
            caster
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|[a, b, c]| {
                    let (a, b, c) = (point(*a), point(*b), point(*c));
                    (b - a).cross(c - a).dot(a + b + c) > 0.0
                })
                .collect()
        };
        let plain = crate::ground::merge(&cube_scene(), &options, None);
        let mut mirrored = cube_scene();
        mirrored.instances[0].model = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        assert_eq!(
            outward(&crate::ground::merge(&mirrored, &options, None)),
            outward(&plain)
        );
        let mut flat = cube_scene();
        flat.instances[0].model = Mat4::from_scale(Vec3::ZERO);
        assert!(crate::ground::prepare(&flat, &options, None).is_none());

        let scene = cube_scene();
        let bake = crate::ground::prepare(&scene, &options, None).expect("bake");
        let ground = crate::GroundOptions::default();
        let centre = Vec3::from(bake.frame.center_point(&bake.basis).map(|v| v as f32));
        let up = Vec3::from(bake.basis.up.map(|v| v as f32));
        let looking = |forward: Vec3| CameraState {
            projection: Mat4::IDENTITY,
            view: glam::camera::rh::view::look_to_mat4(
                centre + up * 10.0,
                forward,
                forward.any_orthonormal_vector(),
            ),
            forward,
            target_depth: 1.0,
        };
        let uniform = |camera: &CameraState, orthographic: bool| {
            crate::ground::composite_uniform(&bake, &ground, camera, orthographic, &[]).is_some()
        };
        // An orthographic camera fades by its own axis, wherever it stands.
        assert!(uniform(&looking(-up), true));
        assert!(!uniform(&looking(up), true));
        // A perspective camera standing on the shadow's centre sees it.
        let mut on_centre = looking(-up);
        on_centre.view =
            glam::camera::rh::view::look_to_mat4(centre, -up, up.any_orthonormal_vector());
        assert!(uniform(&on_centre, false));
    }

    /// musl starts every process at a 128 KiB default and never lowers it, so
    /// the raise is observable once per process: it reports movement exactly
    /// when there was room to move, and leaves the target in place after.
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    mod musl_default_thread_stack {
        use super::*;

        fn default_stack_bytes() -> usize {
            let mut attr = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
            let mut size = 0;
            unsafe {
                assert_eq!(pthread_getattr_default_np(attr.as_mut_ptr()), 0);
                assert_eq!(libc::pthread_attr_getstacksize(attr.as_ptr(), &mut size), 0);
            }
            size
        }

        #[test]
        fn raises_the_default_to_the_size_glibc_would_have_given_and_holds_it() {
            let below_target = default_stack_bytes() < DRIVER_THREAD_STACK_BYTES;
            assert_eq!(raise_default_thread_stack(), below_target);
            assert_eq!(default_stack_bytes(), DRIVER_THREAD_STACK_BYTES);
            assert!(!raise_default_thread_stack());
            assert_eq!(default_stack_bytes(), DRIVER_THREAD_STACK_BYTES);
        }
    }
}
