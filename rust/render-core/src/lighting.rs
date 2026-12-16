//! Device-owned studio PMREM and integrated GGX response. The neutral room
//! contains equal RGB channels, so one filterable half-float channel suffices.
//! Reproduction and exact upstream identities live beside the embedded assets.

use wgpu::util::DeviceExt;

pub(crate) fn textures(device: &wgpu::Device, queue: &wgpu::Queue) -> [wgpu::TextureView; 2] {
    let mut reader = png::Decoder::new(std::io::Cursor::new(
        include_bytes!("../assets/studio.png").as_slice(),
    ))
    .read_info()
    .expect("embedded studio PNG");
    let mut pixels = vec![0; reader.output_buffer_size().expect("studio size")];
    reader
        .next_frame(&mut pixels)
        .expect("embedded studio pixels");
    [
        (
            "studio PMREM",
            768,
            1024,
            wgpu::TextureFormat::R16Float,
            pixels.as_slice(),
        ),
        (
            "integrated GGX",
            16,
            16,
            wgpu::TextureFormat::Rg16Float,
            include_bytes!("../assets/dfg.bin").as_slice(),
        ),
    ]
    .map(|(label, width, height, format, data)| {
        device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                data,
            )
            .create_view(&wgpu::TextureViewDescriptor::default())
    })
}

/// Face size of the PMREM chain's first level in the Tau viewer
/// (`envResolution`). The chain's roughness schedule depends on it, so the
/// card prefilter steps through it even though the 512-pixel level itself is
/// never stored: like the embedded room, the map keeps 256 pixels and below.
const VIEWER_LOD_MAX: u32 = 9;
/// `LOD_MIN` and the extra-roughness tile count of Three's PMREM layout.
const LOD_MIN: u32 = 4;
const EXTRA_LODS: u32 = 6;
/// Three r184's WebGPU `PMREMGenerator` GGX sample count.
const GGX_SAMPLES: u32 = 512;
/// Size of the packed map, as `nr_cube_uv` addresses it.
const MAP_SIZE: [u32; 2] = [768, 1024];

/// `Level` in `cards.wgsl`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Level {
    origin: [f32; 2],
    size: f32,
    roughness: f32,
    mip: f32,
    samples: u32,
    card_count: u32,
    analytic: u32,
    /// Zenith, horizon and nadir radiance; black when omitted.
    surround: [f32; 3],
}

impl Level {
    fn words(&self) -> [u32; 12] {
        [
            self.origin[0].to_bits(),
            self.origin[1].to_bits(),
            self.size.to_bits(),
            self.roughness.to_bits(),
            self.mip.to_bits(),
            self.samples,
            self.card_count,
            self.analytic,
            self.surround[0].to_bits(),
            self.surround[1].to_bits(),
            self.surround[2].to_bits(),
            0,
        ]
    }
}

/// One PMREM chain step of Three's `_applyGGXFilter`, for chain index
/// `step` (1-based; step 0 is the viewer's unfiltered 512-pixel capture).
fn level(step: u32, card_count: u32, surround: [f32; 3]) -> Level {
    let last = (VIEWER_LOD_MAX - LOD_MIN + EXTRA_LODS) as f32;
    let target = step as f32 / last;
    let source = (step - 1) as f32 / last;
    let size = 1u32 << VIEWER_LOD_MAX.saturating_sub(step).max(LOD_MIN);
    let extra = step.saturating_sub(VIEWER_LOD_MAX - LOD_MIN);
    Level {
        origin: [
            (3 * size * extra) as f32,
            (4 * ((MAP_SIZE[1] / 4) - size)) as f32,
        ],
        size: size as f32,
        roughness: (target * target - source * source).sqrt() * target * 1.25,
        mip: VIEWER_LOD_MAX as f32 - (step - 1) as f32,
        samples: GGX_SAMPLES,
        card_count,
        analytic: u32::from(step == 1),
        surround,
    }
}

/// A card's planar frame, as the Tau viewer's `resolveViewerEnvironmentCards`
/// builds it, in single precision, the precision the GPU evaluates in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ResolvedCard {
    pub(crate) centre: [f32; 3],
    pub(crate) right: [f32; 3],
    pub(crate) up: [f32; 3],
    pub(crate) half_width: f32,
    pub(crate) half_height: f32,
    pub(crate) corner: f32,
    /// Feather in radians on the tangent plane.
    pub(crate) feather: f32,
    pub(crate) radiance: f32,
    /// Cosine of the angle from the centre beyond which the card adds nothing.
    pub(crate) cosine_reach: f32,
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// Resolve a validated card to its frame. Up is +Y projected onto the card
/// plane (-Z for a card at the zenith, +Z at the nadir), right is
/// `up × centre`, and both turn counter-clockwise by the roll as seen from the
/// subject, who looks along +centre.
pub(crate) fn resolve_card(card: &crate::EnvironmentCard) -> ResolvedCard {
    let to_radians = std::f32::consts::PI / 180.0;
    // Scale by the largest component first so that a large or tiny finite
    // direction neither overflows nor underflows its length.
    let scale = card
        .direction
        .iter()
        .fold(0f32, |largest, axis| largest.max(axis.abs()));
    let scaled = card.direction.map(|axis| axis / scale);
    let scaled_length = length(scaled);
    let centre = scaled.map(|axis| axis / scaled_length);
    let projected_up = [
        -centre[1] * centre[0],
        1.0 - centre[1] * centre[1],
        -centre[1] * centre[2],
    ];
    let projected_length = length(projected_up);
    let base_up = if projected_length < 1e-6 {
        [0.0, 0.0, if centre[1] > 0.0 { -1.0 } else { 1.0 }]
    } else {
        projected_up.map(|axis| axis / projected_length)
    };
    let base_right = cross(base_up, centre);
    let roll = card.roll_degrees * to_radians;
    let (sine, cosine) = roll.sin_cos();
    let axis = centre.map(|value| -value);
    let turn = |v: [f32; 3]| {
        let w = cross(axis, v);
        [0, 1, 2].map(|k| v[k] * cosine + w[k] * sine)
    };
    let half_width = (card.size[0] / 2.0 * to_radians).tan();
    let half_height = (card.size[1] / 2.0 * to_radians).tan();
    ResolvedCard {
        centre,
        right: turn(base_right),
        up: turn(base_up),
        half_width,
        half_height,
        corner: card.roundness * half_width.min(half_height),
        feather: card.feather_degrees * to_radians,
        radiance: card.radiance,
        // cos(atan(r)) without the trigonometric round trip.
        cosine_reach: 1.0 / (1.0 + half_width * half_width + half_height * half_height).sqrt(),
    }
}

/// A resolved card as `cards.wgsl` reads it.
fn card_words(card: &ResolvedCard) -> [[f32; 4]; 4] {
    let extend = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
    [
        extend(card.centre, card.radiance),
        extend(card.right, card.half_width),
        extend(card.up, card.half_height),
        [card.corner, card.feather, card.cosine_reach, 0.0],
    ]
}

/// The card uniform and surround for an environment.
fn environment_words(
    environment: &crate::AnalyticEnvironment,
) -> ([[[f32; 4]; 4]; crate::MAX_ENVIRONMENT_CARDS], u32, [f32; 3]) {
    let mut cards = [[[0f32; 4]; 4]; crate::MAX_ENVIRONMENT_CARDS];
    for (slot, card) in cards.iter_mut().zip(&environment.cards) {
        *slot = card_words(&resolve_card(card));
    }
    let count = environment.cards.len().min(crate::MAX_ENVIRONMENT_CARDS) as u32;
    let surround = environment.surround;
    (
        cards,
        count,
        [surround.zenith, surround.horizon, surround.nadir],
    )
}

/// Prefilter an analytic environment into the packed map `nr_cube_uv` reads, as
/// Three's `PMREMGenerator` filters the viewer's baked environment: each GGX
/// step reads the previous level. The caller keeps the result for the last
/// environment only, so a changed surround or cards runs this again.
pub(crate) fn analytic_environment(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    analytic: &crate::AnalyticEnvironment,
) -> wgpu::TextureView {
    let map = |label, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: MAP_SIZE[0],
                height: MAP_SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage,
            view_formats: &[],
        })
    };
    let environment = map(
        "environment PMREM",
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    let scratch = map(
        "environment PMREM step",
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let environment_view = environment.create_view(&wgpu::TextureViewDescriptor::default());
    let scratch_view = scratch.create_view(&wgpu::TextureViewDescriptor::default());
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("environment PMREM"),
        source: wgpu::ShaderSource::Wgsl(
            [include_str!("lighting.wgsl"), include_str!("cards.wgsl")]
                .concat()
                .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("environment PMREM"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_cards"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_cards"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::TextureFormat::R16Float.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("environment PMREM filtering"),
        min_filter: wgpu::FilterMode::Linear,
        mag_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let (card_data, card_count, surround) = environment_words(analytic);
    let card_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("environment cards"),
        contents: bytemuck::cast_slice(&card_data),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("environment PMREM"),
    });
    for step in 1..=VIEWER_LOD_MAX - LOD_MIN + EXTRA_LODS {
        let level = level(step, card_count, surround);
        let level_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("environment PMREM level"),
            contents: bytemuck::cast_slice(&level.words()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("environment PMREM level"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: level_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&environment_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: card_buffer.as_entire_binding(),
                },
            ],
        });
        let size = level.size as u32;
        let [x, y] = level.origin.map(|axis| axis as u32);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("environment PMREM step"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &scratch_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.set_viewport(
                x as f32,
                y as f32,
                (3 * size) as f32,
                (2 * size) as f32,
                0.0,
                1.0,
            );
            pass.set_scissor_rect(x, y, 3 * size, 2 * size);
            pass.draw(0..3, 0..1);
        }
        let origin = wgpu::Origin3d { x, y, z: 0 };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &scratch,
                mip_level: 0,
                origin,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &environment,
                mip_level: 0,
                origin,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: 3 * size,
                height: 2 * size,
                depth_or_array_layers: 1,
            },
        );
    }
    queue.submit([encoder.finish()]);
    environment_view
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnalyticEnvironment, EnvironmentCard, EnvironmentSurround};
    use serde_json::Value;

    /// `nr_cube_uv`'s placement of mip `mip` in the packed map: tile size and
    /// block origin. The prefilter must write each level exactly there.
    fn cube_uv_block(mip: f32) -> (f32, [f32; 2]) {
        let size = mip.max(4.0).exp2();
        (size, [(4.0 - mip).max(0.0) * 48.0, 4.0 * (256.0 - size)])
    }

    #[test]
    fn steps_follow_three_r184s_ggx_chain_into_cube_uvs_layout() {
        let surround = [1.2, 0.45, 0.15];
        let steps: Vec<Level> = (1..=11).map(|step| level(step, 5, surround)).collect();
        // A 512-pixel viewer capture has 12 levels: roughness steps of 1/11.
        let schedule = |step: f32| {
            let (target, source) = (step / 11.0, (step - 1.0) / 11.0);
            (target * target - source * source).sqrt() * target * 1.25
        };
        for (index, level) in steps.iter().enumerate() {
            let step = index as u32 + 1;
            // This step writes mip 9 - step and reads the one above it.
            let written = VIEWER_LOD_MAX as f32 - step as f32;
            assert_eq!(level.mip, written + 1.0, "step {step}");
            let (size, origin) = cube_uv_block(written);
            assert_eq!(level.size, size, "step {step}");
            assert_eq!(level.origin, origin, "step {step}");
            assert!(origin[0] + 3.0 * size <= MAP_SIZE[0] as f32);
            assert!(origin[1] + 2.0 * size <= MAP_SIZE[1] as f32);
            assert!((level.roughness - schedule(step as f32)).abs() < 1e-7);
            assert_eq!(level.samples, 512);
            assert_eq!(level.card_count, 5);
            assert_eq!(level.analytic, u32::from(step == 1));
            assert_eq!(level.surround, surround);
        }
        assert_eq!(steps[0].size, 256.0);
        assert_eq!(steps[10].mip, -1.0);
        let words = level(3, 0, surround).words();
        assert_eq!(words[2], 64f32.to_bits());
        assert_eq!(
            words[8..],
            [1.2f32.to_bits(), 0.45f32.to_bits(), 0.15f32.to_bits(), 0]
        );
    }

    /// Golden values from the Tau viewer's contract evaluator, with their
    /// provenance inside the file.
    fn golden() -> Value {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/environment/softbox-radiance.json"
        ))
        .expect("golden fixture")
    }

    fn numbers<const N: usize>(value: &Value) -> [f64; N] {
        let array = value.as_array().expect("array");
        assert_eq!(array.len(), N);
        std::array::from_fn(|index| array[index].as_f64().expect("number"))
    }

    /// The fixture's environment in render-core's validated form.
    fn environment_of(value: &Value) -> AnalyticEnvironment {
        let surround = &value["surround"];
        let number = |value: &Value| value.as_f64().expect("number") as f32;
        let single = |values: &[f64]| values.iter().map(|&value| value as f32).collect::<Vec<_>>();
        AnalyticEnvironment {
            surround: EnvironmentSurround {
                zenith: number(&surround["zenith"]),
                horizon: number(&surround["horizon"]),
                nadir: number(&surround["nadir"]),
            },
            cards: value["cards"]
                .as_array()
                .expect("cards")
                .iter()
                .map(|card| EnvironmentCard {
                    direction: single(&numbers::<3>(&card["direction"]))
                        .try_into()
                        .expect("three"),
                    size: single(&numbers::<2>(&card["size"]))
                        .try_into()
                        .expect("two"),
                    radiance: number(&card["radiance"]),
                    roundness: number(&card["roundness"]),
                    feather_degrees: number(&card["featherDegrees"]),
                    roll_degrees: card["rollDegrees"].as_f64().unwrap_or(0.0) as f32,
                })
                .collect(),
        }
    }

    #[test]
    fn card_directions_normalize_at_any_finite_scale() {
        for direction in [
            [0.0, 0.0, 1e-7],
            [0.0, 0.0, 1e-30],
            [0.0, 0.0, 1e20],
            [f32::MAX, f32::MAX, f32::MAX],
        ] {
            let card = EnvironmentCard {
                direction,
                size: [10.0, 10.0],
                radiance: 1.0,
                roundness: 0.0,
                feather_degrees: 0.0,
                roll_degrees: 0.0,
            };
            let unit = direction.map(|axis| axis / direction[2]);
            let expected = unit.map(|axis| axis / length(unit));
            let resolved = resolve_card(&card);
            for (actual, expected) in resolved.centre.iter().zip(expected) {
                assert!(
                    (actual - expected).abs() <= 1e-6,
                    "{direction:?}: {:?}",
                    resolved.centre
                );
            }
        }
    }

    #[test]
    fn cards_resolve_to_the_tau_viewers_frames() {
        let golden = golden();
        for block in golden["environments"].as_array().expect("environments") {
            let environment = environment_of(&block["environment"]);
            let expected = block["resolvedCards"].as_array().expect("resolved");
            assert_eq!(environment.cards.len(), expected.len());
            for (card, expected) in environment.cards.iter().zip(expected) {
                let resolved = resolve_card(card);
                let vectors = [
                    (resolved.centre, "centre"),
                    (resolved.right, "right"),
                    (resolved.up, "up"),
                ]
                .into_iter()
                .flat_map(|(actual, key)| {
                    actual
                        .map(f64::from)
                        .into_iter()
                        .zip(numbers::<3>(&expected[key]))
                });
                let scalars = [
                    (resolved.half_width, "halfWidth"),
                    (resolved.half_height, "halfHeight"),
                    (resolved.corner, "corner"),
                    (resolved.feather, "feather"),
                    (resolved.radiance, "radiance"),
                    (resolved.cosine_reach, "cosineReach"),
                ]
                .map(|(actual, key)| (f64::from(actual), expected[key].as_f64().expect("number")));
                let worst = vectors
                    .chain(scalars)
                    .map(|(actual, expected)| {
                        let error = (actual - expected).abs() / expected.abs().max(1.0);
                        // f64::max drops NaN, so a nonfinite frame fails here.
                        assert!(error.is_finite(), "{}: nonfinite frame", block["name"]);
                        error
                    })
                    .fold(0.0, f64::max);
                // Single precision, as the GPU evaluates.
                assert!(worst <= 1e-6, "{}: {worst}", block["name"]);
            }
        }
    }

    /// Evaluates `cards.wgsl`'s `analytic_radiance` on the GPU, through the
    /// same uniforms the prefilter uploads.
    fn gpu_radiance(environment: &AnalyticEnvironment, directions: &[[f32; 3]]) -> Vec<f32> {
        let adapter = pollster::block_on(crate::render::request_adapter(
            wgpu::PowerPreference::HighPerformance,
        ))
        .expect("adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("device");
        let probe = "
@group(0) @binding(5) var<storage, read> probe_directions: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> probe_radiance: array<f32>;

@compute @workgroup_size(64)
fn cs_probe(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x < arrayLength(&probe_radiance)) {
        probe_radiance[id.x] = analytic_radiance(probe_directions[id.x].xyz);
    }
}
";
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("environment probe"),
            source: wgpu::ShaderSource::Wgsl(
                [
                    include_str!("lighting.wgsl"),
                    include_str!("cards.wgsl"),
                    probe,
                ]
                .concat()
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("environment probe"),
            layout: None,
            module: &shader,
            entry_point: Some("cs_probe"),
            compilation_options: Default::default(),
            cache: None,
        });
        let (card_data, card_count, surround) = environment_words(environment);
        let uniform = |contents: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        let level_buffer = uniform(bytemuck::cast_slice(
            &level(1, card_count, surround).words(),
        ));
        let card_buffer = uniform(bytemuck::cast_slice(&card_data));
        let padded: Vec<[f32; 4]> = directions.iter().map(|&[x, y, z]| [x, y, z, 0.0]).collect();
        let direction_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&padded),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let size = (directions.len() * 4) as u64;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: level_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: card_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: direction_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(directions.len().div_ceil(64) as u32, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |result| {
            result.expect("map probe");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        bytemuck::cast_slice::<u8, f32>(&readback.slice(..).get_mapped_range().expect("mapped"))
            .to_vec()
    }

    #[test]
    fn analytic_radiance_matches_the_tau_viewers_evaluator() {
        let golden = golden();
        for block in golden["environments"].as_array().expect("environments") {
            let environment = environment_of(&block["environment"]);
            let samples: Vec<[f64; 4]> = block["samples"]
                .as_array()
                .expect("samples")
                .iter()
                .map(numbers)
                .collect();
            let directions: Vec<[f32; 3]> = samples
                .iter()
                .map(|sample| [sample[0] as f32, sample[1] as f32, sample[2] as f32])
                .collect();
            let actual = gpu_radiance(&environment, &directions);
            let name = &block["name"];
            // A NaN never exceeds the running worst, so a nonfinite sample
            // fails here, by its index.
            let nonfinite = actual.iter().position(|value| !value.is_finite());
            assert_eq!(nonfinite, None, "{name}: first nonfinite sample");
            let mut worst = (0.0f64, 0usize);
            for (index, (sample, value)) in samples.iter().zip(&actual).enumerate() {
                let error = (f64::from(*value) - sample[3]).abs() / sample[3].abs().max(1.0);
                if error > worst.0 {
                    worst = (error, index);
                }
            }
            eprintln!(
                "{}: {} directions, largest relative error {:.3e} at {:?} ({} vs {})",
                block["name"],
                samples.len(),
                worst.0,
                samples[worst.1],
                actual[worst.1],
                samples[worst.1][3]
            );
            assert!(worst.0 <= 1e-4, "{}: {worst:?}", block["name"]);
        }
    }
}
