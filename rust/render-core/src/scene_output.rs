//! The output composite for a gradient background or a ground
//! (`scene_output.wgsl`). It
//! compiles from its own module, built for the first request that needs it,
//! so every other request keeps its module, pipelines and bytes.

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
}

impl OutputFlags {
    /// The flags a view needs, or `None` while `fs_output` alone serves it.
    pub(crate) fn of(options: &RenderOptions, glow: bool, ground: bool) -> Option<Self> {
        let gradient = options.background_gradient.is_some();
        (gradient || ground).then_some(Self {
            gradient,
            glow,
            ground,
        })
    }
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
    pipelines: Vec<(OutputFlags, wgpu::RenderPipeline)>,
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
        let texture = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let filterable = wgpu::TextureSampleType::Float { filterable: true };
        entries.extend([
            texture(9, filterable),
            texture(10, filterable),
            texture(11, wgpu::TextureSampleType::Depth),
        ]);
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

    /// The composite pipeline for these flags, built on first use.
    pub(crate) fn pipeline(
        &mut self,
        device: &wgpu::Device,
        flags: OutputFlags,
        format: wgpu::TextureFormat,
    ) -> &wgpu::RenderPipeline {
        let index = if let Some(index) = self.pipelines.iter().position(|(kept, _)| *kept == flags)
        {
            index
        } else {
            let constants = [
                ("OUTPUT_GRADIENT", f64::from(u8::from(flags.gradient))),
                ("OUTPUT_GLOW", f64::from(u8::from(flags.glow))),
                ("OUTPUT_GROUND", f64::from(u8::from(flags.ground))),
            ];
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("scene output composite"),
                layout: Some(&self.pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &self.module,
                    entry_point: Some("vs_screen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &self.module,
                    entry_point: Some("fs_output_scene"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
            self.pipelines.push((flags, pipeline));
            self.pipelines.len() - 1
        };
        &self.pipelines[index].1
    }

    /// The pipeline [`Self::pipeline`] built for these flags.
    pub(crate) fn cached(&self, flags: OutputFlags) -> &wgpu::RenderPipeline {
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
    fn only_a_gradient_or_a_ground_needs_the_scene_output() {
        let mut options = RenderOptions::default();
        assert_eq!(OutputFlags::of(&options, true, false), None);
        assert_eq!(
            OutputFlags::of(&options, false, true),
            Some(OutputFlags {
                gradient: false,
                glow: false,
                ground: true,
            })
        );
        options.background_gradient = Some(gradient(180.0));
        assert_eq!(
            OutputFlags::of(&options, true, false),
            Some(OutputFlags {
                gradient: true,
                glow: true,
                ground: false,
            })
        );
    }
}
