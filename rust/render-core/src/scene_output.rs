//! The backdrop and output composite for an opaque or gradient background or
//! a ground (`scene_output.wgsl`). It compiles from its own module, built for
//! the first request that needs it, so every other request keeps its module,
//! pipelines and bytes.

use crate::{BackgroundGradient, MAX_GRADIENT_STOPS, RenderOptions};

/// Which parts the scene output composite draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputFlags {
    /// A gradient background, in place of `frame.background`.
    pub(crate) gradient: bool,
    /// The light sources' glow over the background.
    pub(crate) glow: bool,
    /// The ground's floor composite and light pool.
    pub(crate) ground: bool,
    /// An opaque backdrop: the background and glow composite under the
    /// surfaces in linear light before FXAA, as the Tau viewer's scene pass
    /// draws them, the floor over the finished frame and its edges, as its
    /// overlay draws it, and the output pass only encodes the frame.
    pub(crate) under: bool,
}

impl OutputFlags {
    /// The flags a view needs, or `None` while `fs_output` alone serves it.
    pub(crate) fn of(options: &RenderOptions, glow: bool, ground: bool) -> Option<Self> {
        let gradient = options.background_gradient.is_some();
        let under = options.background_gradient.as_ref().map_or_else(
            || options.background.is_some_and(|color| color[3] >= 1.0),
            BackgroundGradient::is_opaque,
        );
        (gradient || ground || under).then_some(Self {
            gradient,
            glow,
            ground,
            under,
        })
    }
}

/// The pipelines of one set of [`OutputFlags`].
pub(crate) struct OutputPipelines {
    /// The output composite (`fs_output_scene`) into the encoded target.
    pub(crate) output: wgpu::RenderPipeline,
    /// For an opaque backdrop: the background blended under the
    /// display-transformed surfaces (`fs_backdrop`).
    pub(crate) backdrop: Option<wgpu::RenderPipeline>,
    /// For an opaque backdrop with glow: the glow screen-blended over them
    /// (`fs_backdrop_glow`).
    pub(crate) glow: Option<wgpu::RenderPipeline>,
    /// For an opaque backdrop with a ground: the floor (`fs_floor`) and its
    /// pool (`fs_pool`) over the filtered frame and its edges, depth-tested
    /// against the surfaces, as the viewer's overlay draws its floor quads.
    pub(crate) floor: Option<[wgpu::RenderPipeline; 2]>,
}

/// Floats in the `SceneOutput` uniform: the gradient line, eight stop colours
/// and eight offsets.
pub(crate) const GRADIENT_FLOATS: usize = 4 + 4 * MAX_GRADIENT_STOPS + MAX_GRADIENT_STOPS;
/// Then the ground: the inverse view-projection, nine vectors and the pool lights.
pub(crate) const UNIFORM_FLOATS: usize = GRADIENT_FLOATS + 16 + 4 * 9 + 3 * 4 * POOL_LIGHTS;
/// Most lights the floor pool takes, as the viewer's `emission.lights.maxLights`.
pub(crate) const POOL_LIGHTS: usize = 4;

pub(crate) struct SceneOutput {
    module: wgpu::ShaderModule,
    pub(crate) layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pub(crate) uniform: wgpu::Buffer,
    pipelines: Vec<(OutputFlags, OutputPipelines)>,
}

impl SceneOutput {
    /// The module, layouts and uniform; pipelines follow on first use.
    pub(crate) fn new(
        device: &wgpu::Device,
        source: String,
        groups: [&wgpu::BindGroupLayout; 3],
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene output"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let mut entries = crate::render::scene_layout_entries();
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 8,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        entries.extend([texture(9), texture(10)]);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene output"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene output"),
            bind_group_layouts: &[
                Some(groups[0]),
                Some(groups[1]),
                Some(groups[2]),
                Some(&layout),
            ],
            immediate_size: 0,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene output"),
            size: (UNIFORM_FLOATS * 4) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            module,
            layout,
            pipeline_layout,
            uniform,
            pipelines: Vec::new(),
        }
    }

    /// The composite pipelines for these flags, built on first use. The
    /// backdrop pipelines draw into the display-transform pass, so they take
    /// its `hdr` colour and `depth` formats.
    pub(crate) fn pipeline(
        &mut self,
        device: &wgpu::Device,
        flags: OutputFlags,
        format: wgpu::TextureFormat,
        hdr: wgpu::TextureFormat,
        depth: wgpu::TextureFormat,
    ) {
        if self.pipelines.iter().any(|(kept, _)| *kept == flags) {
            return;
        }
        let constants = [
            ("OUTPUT_GRADIENT", f64::from(u8::from(flags.gradient))),
            ("OUTPUT_GLOW", f64::from(u8::from(flags.glow))),
            ("OUTPUT_GROUND", f64::from(u8::from(flags.ground))),
            ("OUTPUT_UNDER", f64::from(u8::from(flags.under))),
        ];
        let make =
            |label,
             entry_point,
             format,
             blend,
             depth: Option<(wgpu::TextureFormat, wgpu::CompareFunction)>| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&self.pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &self.module,
                        entry_point: Some("vs_screen"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &self.module,
                        entry_point: Some(entry_point),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &constants,
                            ..Default::default()
                        },
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: depth.map(|(format, depth_compare)| wgpu::DepthStencilState {
                        format,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(depth_compare),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        // Under: what the surfaces leave uncovered shows the backdrop,
        // `surface + backdrop·(1 − coverage)` in premultiplied linear light.
        let under = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let keep_alpha = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        // Screen: `frame·(1 − glow) + glow`, keeping the frame's coverage.
        let screen = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrc,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: keep_alpha,
        };
        // Over: `layer + frame·(1 − alpha)` from a premultiplied layer, keeping
        // the opaque frame's coverage; a layer with zero alpha adds.
        let over = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: keep_alpha,
        };
        let pipelines = OutputPipelines {
            output: make(
                "scene output composite",
                "fs_output_scene",
                format,
                None,
                None,
            ),
            backdrop: flags.under.then(|| {
                make(
                    "scene backdrop",
                    "fs_backdrop",
                    hdr,
                    Some(wgpu::BlendState {
                        color: under,
                        alpha: under,
                    }),
                    Some((depth, wgpu::CompareFunction::Always)),
                )
            }),
            glow: (flags.under && flags.glow).then(|| {
                make(
                    "scene backdrop glow",
                    "fs_backdrop_glow",
                    hdr,
                    Some(screen),
                    Some((depth, wgpu::CompareFunction::Always)),
                )
            }),
            floor: (flags.under && flags.ground).then(|| {
                // Three's default `LessEqual` against the biased surface depth.
                let tested = Some((depth, wgpu::CompareFunction::LessEqual));
                [("scene floor", "fs_floor"), ("scene floor pool", "fs_pool")]
                    .map(|(label, entry_point)| make(label, entry_point, hdr, Some(over), tested))
            }),
        };
        self.pipelines.push((flags, pipelines));
    }

    /// The pipelines [`Self::pipeline`] built for these flags.
    pub(crate) fn cached(&self, flags: OutputFlags) -> &OutputPipelines {
        &self
            .pipelines
            .iter()
            .find(|(kept, _)| *kept == flags)
            .expect("scene output pipeline built before the view encodes")
            .1
    }
}

/// Sine and cosine of an angle in degrees, exact at multiples of 90° so the
/// default top-to-bottom line has no stray horizontal term.
fn sin_cos_degrees(degrees: f64) -> (f64, f64) {
    let turned = degrees.rem_euclid(360.0);
    if turned % 90.0 == 0.0 {
        return match turned as u32 {
            0 => (0.0, 1.0),
            90 => (1.0, 0.0),
            180 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        };
    }
    turned.to_radians().sin_cos()
}

/// The `SceneOutput` uniform for a view: the gradient line as CSS
/// `linear-gradient` places it over a `width × height` image, and the stops
/// in premultiplied display sRGB. The line parameter at pixel `p` (top-left
/// origin) is `dot(p, xy) + z`: 0 at the start corner's line, 1 at the end.
pub(crate) fn uniform(
    gradient: &BackgroundGradient,
    width: u32,
    height: u32,
) -> [f32; GRADIENT_FLOATS] {
    let mut data = [0f32; GRADIENT_FLOATS];
    let (sin, cos) = sin_cos_degrees(f64::from(gradient.angle));
    // CSS: 0deg points up, 90deg right; image rows run down.
    let direction = (sin, -cos);
    let (width, height) = (f64::from(width), f64::from(height));
    let length = (width * sin).abs() + (height * cos).abs();
    let center = direction.0 * width / 2.0 + direction.1 * height / 2.0;
    data[0] = (direction.0 / length) as f32;
    data[1] = (direction.1 / length) as f32;
    data[2] = (0.5 - center / length) as f32;
    data[3] = f32::from_bits(gradient.stops.len() as u32);
    for (index, (color, offset)) in gradient.stops.iter().enumerate() {
        let alpha = color[3];
        data[4 + index * 4..8 + index * 4].copy_from_slice(&[
            color[0] * alpha,
            color[1] * alpha,
            color[2] * alpha,
            alpha,
        ]);
        data[4 + 4 * MAX_GRADIENT_STOPS + index] = *offset;
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(angle: f32) -> BackgroundGradient {
        BackgroundGradient {
            angle,
            stops: vec![([1.0, 0.5, 0.0, 1.0], 0.0), ([0.0, 0.0, 1.0, 0.5], 1.0)],
        }
    }

    fn parameter(data: &[f32; GRADIENT_FLOATS], x: f32, y: f32) -> f32 {
        x * data[0] + y * data[1] + data[2]
    }

    #[test]
    fn the_gradient_line_follows_css_angles() {
        // 180° runs top to bottom: the parameter is the row over the height.
        let down = uniform(&gradient(180.0), 200, 100);
        assert_eq!([down[0], down[1], down[2]], [0.0, 0.01, 0.0]);
        // 0° runs bottom to top, 90° left to right, 270° right to left.
        let up = uniform(&gradient(0.0), 200, 100);
        assert_eq!(parameter(&up, 13.0, 100.0), 0.0);
        assert_eq!(parameter(&up, 13.0, 0.0), 1.0);
        let right = uniform(&gradient(90.0), 200, 100);
        assert_eq!(parameter(&right, 0.0, 7.0), 0.0);
        assert_eq!(parameter(&right, 200.0, 7.0), 1.0);
        let left = uniform(&gradient(-90.0), 200, 100);
        assert_eq!(parameter(&left, 200.0, 7.0), 0.0);
        // A diagonal reaches 0 and 1 exactly at its corners, as CSS sizes it.
        let diagonal = uniform(&gradient(135.0), 200, 100);
        assert!(parameter(&diagonal, 0.0, 0.0).abs() < 1e-6);
        assert!((parameter(&diagonal, 200.0, 100.0) - 1.0).abs() < 1e-6);
        assert!((parameter(&diagonal, 100.0, 50.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn stops_are_premultiplied_with_their_offsets_and_count() {
        let data = uniform(&gradient(180.0), 16, 16);
        assert_eq!(data[3].to_bits(), 2);
        assert_eq!(&data[4..12], &[1.0, 0.5, 0.0, 1.0, 0.0, 0.0, 0.5, 0.5]);
        assert_eq!(data[4 + 4 * MAX_GRADIENT_STOPS + 1], 1.0);
    }

    #[test]
    fn a_gradient_a_ground_or_an_opaque_background_needs_the_scene_output() {
        let mut options = RenderOptions::default();
        assert_eq!(OutputFlags::of(&options, true, false), None);
        options.background = Some([0.2, 0.4, 0.6, 0.5]);
        assert_eq!(OutputFlags::of(&options, true, false), None);
        assert_eq!(
            OutputFlags::of(&options, false, true),
            Some(OutputFlags {
                gradient: false,
                glow: false,
                ground: true,
                under: false,
            })
        );
        options.background = Some([0.2, 0.4, 0.6, 1.0]);
        assert_eq!(
            OutputFlags::of(&options, true, false),
            Some(OutputFlags {
                gradient: false,
                glow: true,
                ground: false,
                under: true,
            })
        );
        options.background_gradient = Some(gradient(180.0));
        assert_eq!(
            OutputFlags::of(&options, true, false),
            Some(OutputFlags {
                gradient: true,
                glow: true,
                ground: false,
                under: false,
            })
        );
        options.background_gradient = Some(BackgroundGradient {
            angle: 180.0,
            stops: vec![([1.0, 0.5, 0.0, 1.0], 0.0), ([0.0, 0.0, 1.0, 1.0], 1.0)],
        });
        assert_eq!(
            OutputFlags::of(&options, false, true),
            Some(OutputFlags {
                gradient: true,
                glow: false,
                ground: true,
                under: true,
            })
        );
    }
}
