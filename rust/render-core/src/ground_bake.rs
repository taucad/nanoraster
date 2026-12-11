//! The ground bake on the GPU (`ground.wgsl`): the area shadow and the contact
//! seam of one [`GroundBake`], into textures the output composite samples.
//! Built on the first ground and kept; a bake is redrawn only when a view's
//! visible set brings a different one.

use crate::ground::{self, GroundBake};
use wgpu::util::DeviceExt;

/// The viewer's `full` tier: both bakes at 512 texels a side.
const RESOLUTION: u32 = 512;
const AREA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const CONTACT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// One blur pass's step, padded to the uniform offset alignment.
const SLOT: u64 = 256;
/// Two blur iterations, each horizontal then vertical, for each of two bakes.
const BLUR_PASSES: u64 = 8;
const BAKE_FLOATS: usize = 20 + 4 * ground::SAMPLES;

/// One bake's three targets: the drawn source and the blur's scratch and output.
struct Chain {
    source: wgpu::TextureView,
    scratch: wgpu::TextureView,
    output: wgpu::TextureView,
    depth: wgpu::TextureView,
}

impl Chain {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let target = |format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("ground bake"),
                    size: wgpu::Extent3d {
                        width: RESOLUTION,
                        height: RESOLUTION,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let color = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        Self {
            source: target(format, color),
            scratch: target(format, color),
            output: target(format, color),
            depth: target(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT),
        }
    }

    fn views(&self) -> [&wgpu::TextureView; 4] {
        [&self.source, &self.scratch, &self.output, &self.depth]
    }
}

pub(crate) struct GroundBaker {
    bake_layout: wgpu::BindGroupLayout,
    blur_layout: wgpu::BindGroupLayout,
    projection: wgpu::RenderPipeline,
    seam: wgpu::RenderPipeline,
    area_blur: wgpu::RenderPipeline,
    contact_blur: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    steps: wgpu::Buffer,
    sampler: wgpu::Sampler,
    area: Chain,
    contact: Chain,
    /// The bake the textures hold.
    baked: Option<u64>,
}

impl Drop for GroundBaker {
    fn drop(&mut self) {
        for view in self.area.views().into_iter().chain(self.contact.views()) {
            view.texture().destroy();
        }
    }
}

impl GroundBaker {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ground"),
            source: wgpu::ShaderSource::Wgsl(include_str!("ground.wgsl").into()),
        });
        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bake_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ground bake"),
            entries: &[uniform_entry(
                0,
                wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            )],
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ground blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(2, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let layout = |group: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ground"),
                bind_group_layouts: &[Some(group)],
                immediate_size: 0,
            })
        };
        let (bake_pipeline_layout, blur_pipeline_layout) =
            (layout(&bake_layout), layout(&blur_layout));
        let position = wgpu::VertexBufferLayout {
            array_stride: 12,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        let draw = |vertex, fragment, format, blend, cull_mode| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&bake_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[Some(position.clone())],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        // The viewer draws the projection's back faces only (`BackSide`), seen
        // from above, and both sides of the seam.
        let projection = draw(
            "vs_projection",
            "fs_projection",
            AREA_FORMAT,
            Some(wgpu::BlendState {
                color: additive,
                alpha: additive,
            }),
            Some(wgpu::Face::Front),
        );
        let seam = draw("vs_seam", "fs_seam", CONTACT_FORMAT, None, None);
        let blur = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ground blur"),
                layout: Some(&blur_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_blur"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_blur"),
                    compilation_options: Default::default(),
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
            })
        };
        Self {
            projection,
            seam,
            area_blur: blur(AREA_FORMAT),
            contact_blur: blur(CONTACT_FORMAT),
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ground bake"),
                size: (BAKE_FLOATS * 4) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            steps: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ground blur"),
                size: SLOT * BLUR_PASSES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            // Bilinear and clamped to the edge, as the viewer's targets sample.
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("ground"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            area: Chain::new(device, AREA_FORMAT),
            contact: Chain::new(device, CONTACT_FORMAT),
            bake_layout,
            blur_layout,
            baked: None,
        }
    }

    /// The baked area shadow and contact seam.
    pub(crate) fn textures(&self) -> (&wgpu::TextureView, &wgpu::TextureView) {
        (&self.area.output, &self.contact.output)
    }

    /// Encode `bake` unless the textures already hold it; whether it did.
    pub(crate) fn bake(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bake: &GroundBake,
    ) -> bool {
        if self.baked == Some(bake.id) {
            return false;
        }
        self.baked = Some(bake.id);
        let frame = &bake.frame;
        let basis = &bake.basis;
        let mut data = [0f32; BAKE_FLOATS];
        let near = frame.floor - ground::CONTACT_NEAR_OFFSET * frame.diagonal;
        let cut = -ground::CUT_BELOW_FLOOR * frame.diagonal;
        let weight = 1.0 / ground::SAMPLES as f64;
        for (slot, (axis, w)) in [
            (basis.across, frame.floor),
            (basis.along, cut),
            (basis.up, weight),
        ]
        .into_iter()
        .enumerate()
        {
            data[slot * 4..slot * 4 + 4].copy_from_slice(&[
                axis[0] as f32,
                axis[1] as f32,
                axis[2] as f32,
                w as f32,
            ]);
        }
        data[12..20].copy_from_slice(&[
            frame.center[0] as f32,
            frame.center[1] as f32,
            (frame.area_side / 2.0) as f32,
            near as f32,
            (ground::CONTACT_RANGE * frame.diagonal) as f32,
            0.0,
            0.0,
            0.0,
        ]);
        for (index, sample) in ground::samples(ground::SAMPLES, frame.cone_degrees)
            .into_iter()
            .enumerate()
        {
            data[20 + index * 4..23 + index * 4].copy_from_slice(&sample);
        }
        queue.write_buffer(&self.uniform, 0, bytemuck::cast_slice(&data));
        let positions = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground caster"),
            contents: bytemuck::cast_slice(&bake.caster.positions),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ground caster"),
            contents: bytemuck::cast_slice(&bake.caster.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ground bake"),
            layout: &self.bake_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.uniform.as_entire_binding(),
            }],
        });
        let count = bake.caster.indices.len() as u32;
        self.draw(
            encoder,
            &self.area,
            &self.projection,
            &group,
            (&positions, &indices),
            count,
            ground::SAMPLES as u32,
        );
        self.blur(
            device,
            queue,
            encoder,
            &self.area,
            &self.area_blur,
            0,
            [frame.blur_step, frame.blur_step * 0.5],
        );
        if frame.has_contact() {
            // The seam's quad is `contact_side` across; the bake uniform's half
            // side is rewritten for it after the area pass reads the first.
            let seam_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ground seam"),
                contents: bytemuck::cast_slice(&{
                    let mut seam = data;
                    seam[14] = (frame.contact_side / 2.0) as f32;
                    seam
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let seam_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ground seam"),
                layout: &self.bake_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: seam_uniform.as_entire_binding(),
                }],
            });
            self.draw(
                encoder,
                &self.contact,
                &self.seam,
                &seam_group,
                (&positions, &indices),
                count,
                1,
            );
            self.blur(
                device,
                queue,
                encoder,
                &self.contact,
                &self.contact_blur,
                4,
                ground::Frame::contact_steps(),
            );
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        chain: &Chain,
        pipeline: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
        (positions, indices): (&wgpu::Buffer, &wgpu::Buffer),
        count: u32,
        instances: u32,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ground bake"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &chain.source,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &chain.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_vertex_buffer(0, positions.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..count, 0, 0..instances);
    }

    /// The viewer's blur: per step, horizontal into scratch, vertical into
    /// output, the first step reading the source and the second the output.
    #[allow(clippy::too_many_arguments)]
    fn blur(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        chain: &Chain,
        pipeline: &wgpu::RenderPipeline,
        first_slot: u64,
        steps: [f64; 2],
    ) {
        let passes = steps.iter().enumerate().flat_map(|(index, &step)| {
            let input = if index == 0 {
                &chain.source
            } else {
                &chain.output
            };
            [
                (input, &chain.scratch, [step as f32, 0.0]),
                (&chain.scratch, &chain.output, [0.0, step as f32]),
            ]
        });
        for (index, (input, output, step)) in passes.enumerate() {
            let offset = SLOT * (first_slot + index as u64);
            queue.write_buffer(
                &self.steps,
                offset,
                bytemuck::cast_slice(&[step[0], step[1], 0.0, 0.0]),
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ground blur"),
                layout: &self.blur_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(input),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.steps,
                            offset,
                            size: wgpu::BufferSize::new(16),
                        }),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ground blur"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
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
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ground::{Basis, Caster, resolve_frame};

    fn from_f16(half: u16) -> f64 {
        let exponent = i32::from(half >> 10);
        let mantissa = f64::from(half & 0x3ff) / 1024.0;
        (f64::from(u8::from(exponent > 0)) + mantissa) * 2f64.powi(exponent.max(1) - 15)
    }

    fn to_f16(value: f64) -> f64 {
        from_f16(half_bits(value))
    }

    /// Round-to-nearest-even half float bits of a non-negative value.
    fn half_bits(value: f64) -> u16 {
        if value < 2f64.powi(-14) {
            return (value * 2f64.powi(24)).round_ties_even() as u16;
        }
        let exponent = value.log2().floor() as i32;
        let mantissa = (value / 2f64.powi(exponent) - 1.0) * 1024.0;
        let rounded = mantissa.round_ties_even();
        ((exponent + 15) as u16) * 1024 + rounded as u16
    }

    /// A square texture of f64 texels, row-major, top row first.
    struct Image(Vec<f64>);

    impl Image {
        fn texel(&self, x: i64, y: i64) -> f64 {
            let size = i64::from(RESOLUTION);
            self.0[(y.clamp(0, size - 1) * size + x.clamp(0, size - 1)) as usize]
        }

        /// Bilinear and clamped to the edge, as the blur samples.
        fn sample(&self, u: f64, v: f64) -> f64 {
            let size = f64::from(RESOLUTION);
            let (x, y) = (u * size - 0.5, v * size - 0.5);
            let (x0, y0) = (x.floor(), y.floor());
            let (fx, fy) = (x - x0, y - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let top = self.texel(x0, y0) * (1.0 - fx) + self.texel(x0 + 1, y0) * fx;
            let bottom = self.texel(x0, y0 + 1) * (1.0 - fx) + self.texel(x0 + 1, y0 + 1) * fx;
            top * (1.0 - fy) + bottom * fy
        }

        /// The viewer's two blur steps, each stored through `store`.
        fn blurred(mut self, steps: [f64; 2], store: impl Fn(f64) -> f64) -> Self {
            let kernel = [0.051, 0.0918, 0.12245, 0.1531, 0.1633];
            let size = RESOLUTION as usize;
            for step in steps {
                for direction in [[step, 0.0], [0.0, step]] {
                    let mut next = vec![0.0; size * size];
                    for y in 0..size {
                        for x in 0..size {
                            let (u, v) = (
                                (x as f64 + 0.5) / size as f64,
                                (y as f64 + 0.5) / size as f64,
                            );
                            let mut sum = 0.0;
                            for tap in -4i32..=4 {
                                sum += self.sample(
                                    u + direction[0] * f64::from(tap),
                                    v + direction[1] * f64::from(tap),
                                ) * kernel[4 - tap.unsigned_abs() as usize];
                            }
                            next[y * size + x] = store(sum);
                        }
                    }
                    self = Self(next);
                }
            }
            self
        }
    }

    fn read(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        texel: u32,
    ) -> Vec<u8> {
        let row = RESOLUTION * texel;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * RESOLUTION),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            view.texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            view.texture().size(),
        );
        queue.submit([encoder.finish()]);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, |result| result.expect("map"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        readback
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .to_vec()
    }

    /// A 2 × 2 sheet at `height` over the glTF floor, facing down.
    fn sheet(height: f32) -> Caster {
        Caster {
            positions: vec![
                -1.0, height, -1.0, 1.0, height, -1.0, 1.0, height, 1.0, -1.0, height, 1.0,
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    #[test]
    fn the_bake_matches_the_viewers_projection_seam_and_blur() {
        let renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("GPU");
        let (device, queue) = renderer.device_and_queue();
        let basis = Basis::of(&crate::GroundOptions::default());
        let mut baker = GroundBaker::new(device);
        let size = RESOLUTION as usize;
        // Texel centres on the floor: (across, along) = (z, x).
        let coordinates = |index: usize, side: f64, center: [f64; 2]| {
            let (x, y) = (index % size, index / size);
            [
                ((x as f64 + 0.5) / size as f64 - 0.5) * side + center[0],
                -((y as f64 + 0.5) / size as f64 - 0.5) * side + center[1],
            ]
        };
        let inside = |[a, b]: [f64; 2]| a.abs() < 1.0 && b.abs() < 1.0;

        // Lifted 0.3: an area shadow, and no seam.
        let caster = sheet(0.3);
        let frame = resolve_frame(caster.bounds(), &basis, 0.002, 0.5).expect("frame");
        assert_eq!(frame.floor, 0.0);
        assert!(!frame.has_contact());
        let bake = GroundBake {
            id: 7,
            visible: None,
            surfaces: true,
            caster,
            frame,
            basis,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(baker.bake(device, queue, &mut encoder, &bake));
        queue.submit([encoder.finish()]);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(
            !baker.bake(device, queue, &mut encoder, &bake),
            "a repeated bake is kept"
        );
        let samples = ground::samples(ground::SAMPLES, frame.cone_degrees);
        let projected = Image(
            (0..size * size)
                .map(|index| {
                    let [a, b] = coordinates(index, frame.area_side, frame.center);
                    let covered = samples
                        .iter()
                        .filter(|sample| {
                            inside([
                                a + f64::from(sample[0]) * 0.3,
                                b + f64::from(sample[1]) * 0.3,
                            ])
                        })
                        .count();
                    to_f16(covered as f64 / ground::SAMPLES as f64)
                })
                .collect(),
        );
        let expected = projected.blurred([frame.blur_step, frame.blur_step * 0.5], to_f16);
        let bytes = read(device, queue, baker.textures().0, 2);
        let mut peak = 0f64;
        for (index, wanted) in expected.0.iter().enumerate() {
            let actual = from_f16(u16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]]));
            peak = peak.max(actual);
            // Half-float rounding through five stores.
            assert!(
                (actual - wanted).abs() < 0.005,
                "area texel {index}: {actual} against {wanted}"
            );
        }
        assert!(peak > 0.99, "the sheet's shadow is full under it: {peak}");

        // Resting on the floor: the seam is its closeness, squared.
        let caster = sheet(0.001);
        let frame = resolve_frame(caster.bounds(), &basis, 0.002, 0.5).expect("frame");
        assert!(frame.has_contact());
        let distance = (0.001 + ground::CONTACT_NEAR_OFFSET * frame.diagonal)
            / (ground::CONTACT_RANGE * frame.diagonal);
        let unorm = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() / 255.0;
        let seam = Image(
            (0..size * size)
                .map(|index| {
                    if inside(coordinates(index, frame.contact_side, frame.center)) {
                        unorm((1.0 - distance).powi(2))
                    } else {
                        0.0
                    }
                })
                .collect(),
        );
        let expected = seam.blurred(ground::Frame::contact_steps(), unorm);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(baker.bake(
            device,
            queue,
            &mut encoder,
            &GroundBake {
                id: 8,
                caster,
                frame,
                ..bake
            },
        ));
        queue.submit([encoder.finish()]);
        let bytes = read(device, queue, baker.textures().1, 1);
        for (index, wanted) in expected.0.iter().enumerate() {
            let actual = f64::from(bytes[index]) / 255.0;
            assert!(
                (actual - wanted).abs() <= 2.5 / 255.0,
                "seam texel {index}: {actual} against {wanted}"
            );
        }
        assert!(
            bytes.iter().any(|&value| value > 200),
            "the seam is dark under the sheet"
        );
    }
}
