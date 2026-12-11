//! Selective bloom: three.js r184's `BloomNode` over the light-source emission
//! target, as the Tau viewer runs it (`bloom.wgsl`).

/// BloomNode's blur levels.
const LEVELS: usize = 5;
/// BloomNode's kernel radius per level, widest last.
const KERNELS: [u32; LEVELS] = [6, 10, 14, 18, 22];
/// One pass's parameters, padded to the uniform offset alignment.
const SLOT: u64 = 256;
/// The high pass, a horizontal and a vertical blur per level, and the composite.
const PASSES: usize = 2 + 2 * LEVELS;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub(crate) struct BloomPipelines {
    layout: wgpu::BindGroupLayout,
    bright: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    /// Bilinear, clamped to the edge, as BloomNode's render targets sample.
    sampler: wgpu::Sampler,
}

/// BloomNode's render targets: the bright image and each level's horizontal
/// and vertical blur, the first at half the output size, each next one half
/// the last (`Math.round` per axis). The composite lands in `horizontal[0]`.
pub(crate) struct BloomTargets {
    sizes: [(u32, u32); LEVELS],
    bright: wgpu::TextureView,
    horizontal: Vec<wgpu::TextureView>,
    vertical: Vec<wgpu::TextureView>,
}

impl BloomTargets {
    pub(crate) fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let mut sizes = [(0, 0); LEVELS];
        let (mut x, mut y) = (width, height);
        for size in &mut sizes {
            // `Math.round(n / 2)` of a positive integer.
            (x, y) = (x.div_ceil(2), y.div_ceil(2));
            *size = (x, y);
        }
        let target = |(width, height): (u32, u32)| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("bloom"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        Self {
            sizes,
            bright: target(sizes[0]),
            horizontal: sizes.iter().map(|&size| target(size)).collect(),
            vertical: sizes.iter().map(|&size| target(size)).collect(),
        }
    }

    /// The composited glow, at half the output size.
    pub(crate) fn glow(&self) -> &wgpu::TextureView {
        &self.horizontal[0]
    }

    /// Every view, for destruction and the target ledger.
    pub(crate) fn views(&self) -> impl Iterator<Item = &wgpu::TextureView> {
        std::iter::once(&self.bright)
            .chain(&self.horizontal)
            .chain(&self.vertical)
    }
}

/// BloomNode's Gaussian coefficients for one kernel radius, as it computes
/// them in double precision and uploads them as floats.
fn coefficients(kernel: u32) -> [f32; 24] {
    let sigma = f64::from(kernel) / 3.0;
    let mut values = [0.0; 24];
    for (index, value) in values.iter_mut().take(kernel as usize).enumerate() {
        let i = index as f64;
        *value = (0.39894 * (-0.5 * i * i / (sigma * sigma)).exp() / sigma) as f32;
    }
    values
}

fn params(size: (u32, u32), direction: [f32; 2], kernel: u32, bloom: &crate::Bloom) -> [f32; 32] {
    let mut data = [0f32; 32];
    data[..4].copy_from_slice(&[
        1.0 / size.0 as f32,
        1.0 / size.1 as f32,
        direction[0],
        direction[1],
    ]);
    data[4] = f32::from_bits(kernel);
    data[5] = bloom.strength;
    data[6] = bloom.radius;
    data[8..].copy_from_slice(&coefficients(kernel));
    data
}

pub(crate) fn pipelines(device: &wgpu::Device) -> BloomPipelines {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("bloom"),
        source: wgpu::ShaderSource::Wgsl(include_str!("bloom.wgsl").into()),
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
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("bloom"),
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
            texture(1),
            texture(2),
            texture(3),
            texture(4),
            texture(5),
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("bloom"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = |entry_point| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry_point),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_bloom"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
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
    BloomPipelines {
        bright: pipeline("fs_bloom_bright"),
        blur: pipeline("fs_bloom_blur"),
        composite: pipeline("fs_bloom_composite"),
        params: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bloom"),
            size: SLOT * PASSES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        sampler: device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }),
        layout,
    }
}

/// Encode the bloom of `emission` into `targets.glow()`.
pub(crate) fn encode(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    pipelines: &BloomPipelines,
    targets: &BloomTargets,
    emission: &wgpu::TextureView,
    bloom: &crate::Bloom,
) {
    // (pipeline, output, inputs, parameters) per pass, in BloomNode's order.
    let mut passes: Vec<(
        &wgpu::RenderPipeline,
        &wgpu::TextureView,
        [&wgpu::TextureView; 5],
        [f32; 32],
    )> = Vec::with_capacity(PASSES);
    passes.push((
        &pipelines.bright,
        &targets.bright,
        [emission; 5],
        params(targets.sizes[0], [0.0; 2], 0, bloom),
    ));
    let mut input = &targets.bright;
    for (((&size, &kernel), horizontal), vertical) in targets
        .sizes
        .iter()
        .zip(&KERNELS)
        .zip(&targets.horizontal)
        .zip(&targets.vertical)
    {
        passes.push((
            &pipelines.blur,
            horizontal,
            [input; 5],
            params(size, [1.0, 0.0], kernel, bloom),
        ));
        passes.push((
            &pipelines.blur,
            vertical,
            [horizontal; 5],
            params(size, [0.0, 1.0], kernel, bloom),
        ));
        input = vertical;
    }
    let [v0, v1, v2, v3, v4] = [0, 1, 2, 3, 4].map(|level| &targets.vertical[level]);
    passes.push((
        &pipelines.composite,
        &targets.horizontal[0],
        [v0, v1, v2, v3, v4],
        params(targets.sizes[0], [0.0; 2], 0, bloom),
    ));
    for (index, (pipeline, output, inputs, data)) in passes.into_iter().enumerate() {
        let offset = SLOT * index as u64;
        queue.write_buffer(&pipelines.params, offset, bytemuck::cast_slice(&data));
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &pipelines.params,
                offset,
                size: wgpu::BufferSize::new(128),
            }),
        }];
        entries.extend(
            inputs
                .iter()
                .enumerate()
                .map(|(slot, view)| wgpu::BindGroupEntry {
                    binding: slot as u32 + 1,
                    resource: wgpu::BindingResource::TextureView(view),
                }),
        );
        entries.push(wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::Sampler(&pipelines.sampler),
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom"),
            layout: &pipelines.layout,
            entries: &entries,
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bloom"),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// An RGBA image of f64 texels, row-major, top row first.
    struct Image {
        width: usize,
        height: usize,
        texels: Vec<[f64; 4]>,
    }

    impl Image {
        fn new((width, height): (u32, u32)) -> Self {
            Self {
                width: width as usize,
                height: height as usize,
                texels: vec![[0.0; 4]; (width * height) as usize],
            }
        }

        /// Bilinear filtering with clamp-to-edge, as a linear sampler reads.
        fn sample(&self, u: f64, v: f64) -> [f64; 4] {
            let x = u * self.width as f64 - 0.5;
            let y = v * self.height as f64 - 0.5;
            let (x0, y0) = (x.floor(), y.floor());
            let (fx, fy) = (x - x0, y - y0);
            let texel = |x: f64, y: f64| {
                let x = (x as i64).clamp(0, self.width as i64 - 1) as usize;
                let y = (y as i64).clamp(0, self.height as i64 - 1) as usize;
                self.texels[y * self.width + x]
            };
            let mut out = [0.0; 4];
            for (dx, dy, weight) in [
                (0.0, 0.0, (1.0 - fx) * (1.0 - fy)),
                (1.0, 0.0, fx * (1.0 - fy)),
                (0.0, 1.0, (1.0 - fx) * fy),
                (1.0, 1.0, fx * fy),
            ] {
                let value = texel(x0 + dx, y0 + dy);
                for channel in 0..4 {
                    out[channel] += value[channel] * weight;
                }
            }
            out
        }

        fn map(size: (u32, u32), f: impl Fn(f64, f64) -> [f64; 4]) -> Self {
            let mut image = Self::new(size);
            for y in 0..image.height {
                for x in 0..image.width {
                    image.texels[y * image.width + x] = f(
                        (x as f64 + 0.5) / image.width as f64,
                        (y as f64 + 0.5) / image.height as f64,
                    );
                }
            }
            image
        }
    }

    /// three.js r184's BloomNode in double precision, written from its source
    /// independently of `bloom.wgsl`.
    fn reference(input: &Image, sizes: [(u32, u32); LEVELS], bloom: &crate::Bloom) -> Image {
        let bright = Image::map(sizes[0], |u, v| {
            let texel = input.sample(u, v);
            let luminance = 0.2126 * texel[0] + 0.7152 * texel[1] + 0.0722 * texel[2];
            let t = (luminance / 0.01).clamp(0.0, 1.0);
            let alpha = t * t * (3.0 - 2.0 * t);
            texel.map(|channel| channel * alpha)
        });
        let blur = |source: &Image, size: (u32, u32), direction: (f64, f64), kernel: u32| {
            let sigma = f64::from(kernel) / 3.0;
            Image::map(size, |u, v| {
                let mut sum = [0.0; 4];
                for i in 1 - kernel as i64..kernel as i64 {
                    let weight = 0.39894 * (-0.5 * (i * i) as f64 / (sigma * sigma)).exp() / sigma;
                    let texel = source.sample(
                        u + direction.0 / f64::from(size.0) * i as f64,
                        v + direction.1 / f64::from(size.1) * i as f64,
                    );
                    for channel in 0..3 {
                        sum[channel] += texel[channel] * weight;
                    }
                }
                sum[3] = 1.0;
                sum
            })
        };
        let mut levels = Vec::new();
        let mut source = &bright;
        for level in 0..LEVELS {
            let horizontal = blur(source, sizes[level], (1.0, 0.0), KERNELS[level]);
            levels.push(blur(&horizontal, sizes[level], (0.0, 1.0), KERNELS[level]));
            source = &levels[level];
        }
        Image::map(sizes[0], |u, v| {
            let mut sum = [0.0; 4];
            for (level, factor) in [1.0, 0.8, 0.6, 0.4, 0.2].into_iter().enumerate() {
                let weight = factor + (1.2 - 2.0 * factor) * f64::from(bloom.radius);
                let texel = levels[level].sample(u, v);
                for channel in 0..4 {
                    sum[channel] += weight * texel[channel] * f64::from(bloom.strength);
                }
            }
            sum
        })
    }

    /// Half-float bits of a zero or a normal, non-negative value whose
    /// mantissa fits in ten bits, as the test input is.
    fn to_f16(value: f32) -> u16 {
        let bits = value.to_bits();
        let exponent = (((bits >> 23) & 0xff) as i32 - 112).max(0) as u16;
        ((exponent << 10) | ((bits >> 13) & 0x3ff) as u16) * u16::from(value != 0.0)
    }

    /// A non-negative half float, subnormals included.
    fn from_f16(half: u16) -> f64 {
        let exponent = i32::from(half >> 10);
        let mantissa = f64::from(half & 0x3ff) / 1024.0;
        (f64::from(u8::from(exponent > 0)) + mantissa) * 2f64.powi(exponent.max(1) - 15)
    }

    #[test]
    fn bloom_matches_three_bloom_node() {
        let renderer =
            pollster::block_on(crate::Renderer::new(wgpu::PowerPreference::HighPerformance))
                .expect("GPU");
        let (device, queue) = renderer.device_and_queue();
        // Odd sizes exercise BloomNode's rounding at every level.
        let (width, height) = (45u32, 29u32);
        let mut input = Image::new((width, height));
        for (x, y, texel) in [
            (10, 8, [4.0, 2.0, 1.0, 1.0]),
            (30, 20, [0.5, 0.5, 3.0, 1.0]),
            (31, 20, [0.5, 0.5, 3.0, 1.0]),
            // Luminance 0.0039: half way up the high pass's 0..0.01 ramp.
            (40, 3, [0.003_906_25, 0.003_906_25, 0.003_906_25, 1.0]),
        ] {
            input.texels[y * width as usize + x] = texel;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("emission"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let halves: Vec<u16> = input
            .texels
            .iter()
            .flat_map(|texel| texel.map(|channel| to_f16(channel as f32)))
            .collect();
        queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&halves),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: None,
            },
            texture.size(),
        );
        let bloom = crate::Bloom {
            strength: 0.8,
            radius: 0.4,
        };
        let targets = BloomTargets::new(device, width, height);
        assert_eq!(targets.sizes, [(23, 15), (12, 8), (6, 4), (3, 2), (2, 1)]);
        let pipelines = pipelines(device);
        let (glow_width, glow_height) = targets.sizes[0];
        let row = (glow_width * 8).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * glow_height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let view = texture.create_view(&Default::default());
        encode(
            device,
            queue,
            &mut encoder,
            &pipelines,
            &targets,
            &view,
            &bloom,
        );
        encoder.copy_texture_to_buffer(
            targets.glow().texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            targets.glow().texture().size(),
        );
        queue.submit([encoder.finish()]);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, |result| result.expect("map"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let bytes = readback
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .to_vec();
        let expected = reference(&input, targets.sizes, &bloom);
        let mut peak = 0f64;
        for y in 0..glow_height as usize {
            for x in 0..glow_width as usize {
                for channel in 0..3 {
                    let offset = y * row as usize + x * 8 + channel * 2;
                    let actual = from_f16(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
                    let wanted = expected.texels[y * glow_width as usize + x][channel];
                    peak = peak.max(wanted);
                    assert!(
                        (actual - wanted).abs() <= 2e-4 + wanted * 2e-3,
                        "({x}, {y}) channel {channel}: {actual} against {wanted}"
                    );
                }
            }
        }
        assert!(peak > 0.01, "the reference glows: {peak}");
    }
}
