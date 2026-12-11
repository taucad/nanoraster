import { describe, expect, it } from 'vitest';
import type {
  RenderImageOptions,
  RenderImagesOptions,
  RenderOrbit,
  RenderSectionPlane,
  RenderVector3,
  RenderWorld,
  RenderWorldAxis,
} from '#options.js';
import {
  imageFileName,
  imageViewFileName,
  directionFromOrbit,
  orbitFromDirection,
  toImageRequestJson,
  toImagesRequestJson,
} from '#options.js';

const parse = (json: string): Record<string, unknown> => JSON.parse(json) as Record<string, unknown>;

describe('image request serialization', () => {
  it('should admit 8K per axis for single and per-view requests and reject larger extents', () => {
    expect(parse(toImageRequestJson({ format: 'png', width: 8192, height: 8192 }))).toMatchObject({
      width: 8192,
      height: 8192,
    });
    expect(
      parse(toImagesRequestJson({ format: 'png', views: [{ id: 'max', width: 8192, height: 8192 }] })),
    ).toMatchObject({ views: [{ id: 'max', width: 8192, height: 8192 }] });
    expect(() => toImageRequestJson({ format: 'png', width: 8193 })).toThrow();
    expect(() =>
      toImagesRequestJson({ format: 'png', views: [{ id: 'too-large', height: 8193 }] }),
    ).toThrow();
  });

  it('should omit undefined fields and serialize disabled annotations', () => {
    expect(parse(toImageRequestJson({ format: 'webp', axes: false, scaleBar: false }))).toEqual({
      format: 'webp',
      axes: false,
      scaleBar: false,
    });
  });

  it('should serialize every singular option and normalize a hex background', () => {
    const options: RenderImageOptions = {
      format: 'jpeg',
      width: 1920,
      height: 1080,
      quality: 0.8,
      camera: {
        framing: 'fixed',
        position: [4, 3, 2],
        target: [1, 0, -1],
        up: [0, 0, 1],
        projection: { kind: 'orthographic', verticalSpan: 12, zoom: 1.5 },
        clipping: { near: 0.1, far: 100 },
      },
      lineWidth: 1.25,
      surfaces: false,
      lines: true,
      visiblePrimitives: [{ nodeIndex: 2, meshIndex: 1, primitiveIndex: 0 }],
      sections: {
        planes: [{ point: [0, 0, 0], normal: [1, 0, 0] }],
        clipLines: false,
      },
      background: '#FF800040',
      label: 'Front',
      axes: true,
      scaleBar: true,
    };

    expect(parse(toImageRequestJson(options))).toEqual({
      format: 'jpeg',
      width: 1920,
      height: 1080,
      quality: 0.8,
      camera: {
        framing: 'fixed',
        position: [4, 3, 2],
        target: [1, 0, -1],
        up: [0, 0, 1],
        projection: { kind: 'orthographic', verticalSpan: 12, zoom: 1.5 },
        clipping: { near: 0.1, far: 100 },
      },
      lineWidth: 1.25,
      surfaces: false,
      lines: true,
      visiblePrimitives: [{ nodeIndex: 2, meshIndex: 1, primitiveIndex: 0 }],
      sections: {
        planes: [{ point: [0, 0, 0], normal: [1, 0, 0] }],
        clipLines: false,
      },
      background: [1, 128 / 255, 0, 64 / 255],
      label: 'Front',
      axes: true,
      scaleBar: true,
    });
  });

  it('should validate and serialize one shared caller world', () => {
    const world = { up: '+z', forward: '-y', unit: 'millimeter' } as const;
    expect(parse(toImageRequestJson({ format: 'png', world }))).toEqual({ format: 'png', world });
    expect(parse(toImagesRequestJson({ format: 'png', world, views: [{ id: 'front' }] }))).toEqual({
      format: 'png',
      world,
      views: [{ id: 'front' }],
    });

    for (const frame of [
      { up: '+x', forward: '+y' },
      { up: '-x', forward: '+z' },
      { up: '+z', forward: '-y' },
      { up: '-z', forward: '+y' },
    ] as const) {
      expect(parse(toImageRequestJson({ format: 'png', world: frame }))).toMatchObject({ world: frame });
    }
  });

  it('should serialize AO in singular and batch requests and reject malformed controls', () => {
    const ao = { radiusPixels: 12, intensity: 2, distanceFalloff: 0.25 };
    expect(parse(toImageRequestJson({ format: 'raw', ao }))).toEqual({ format: 'raw', ao });
    expect(parse(toImageRequestJson({ format: 'raw', ao: {} }))).toEqual({ format: 'raw', ao: {} });
    expect(parse(toImagesRequestJson({ format: 'raw', ao, views: [{ id: 'front' }] }))).toEqual({
      format: 'raw',
      ao,
      views: [{ id: 'front' }],
    });
    for (const invalid of [
      null,
      [],
      { radiusPixels: 0 },
      { intensity: 9 },
      { distanceFalloff: 0 },
      { radiusPixels: Number.NaN },
      { extra: true },
    ]) {
      expect(() => toImageRequestJson({ format: 'raw', ao: invalid } as RenderImageOptions)).toThrow(
        TypeError,
      );
    }
  });

  it('should serialize gradient backgrounds with normalized stop colours and reject malformed ones by name', () => {
    const background = {
      kind: 'linear',
      angle: 90,
      stops: [
        { offset: 0, color: '#FF000080' },
        { offset: 1, color: [0, 0, 1, 1] },
      ],
    } as const;
    const wire = {
      kind: 'linear',
      angle: 90,
      stops: [
        { offset: 0, color: [1, 0, 0, 128 / 255] },
        { offset: 1, color: [0, 0, 1, 1] },
      ],
    };
    expect(parse(toImageRequestJson({ format: 'raw', background }))).toEqual({
      format: 'raw',
      background: wire,
    });
    expect(parse(toImagesRequestJson({ format: 'raw', background, views: [{ id: 'front' }] }))).toEqual({
      format: 'raw',
      background: wire,
      views: [{ id: 'front' }],
    });
    const stop = { offset: 0, color: '#000000' };
    for (const [value, message] of [
      [{ kind: 'radial', stops: [stop, stop] }, 'background.kind must be linear'],
      [{ kind: 'linear', stops: [stop, stop], size: 1 }, 'background contains unknown property "size"'],
      [
        { kind: 'linear', angle: Number.NaN, stops: [stop, stop] },
        'background.angle must be a finite number',
      ],
      [{ kind: 'linear', stops: [stop] }, 'background.stops must contain between 2 and 8 stops'],
      [{ kind: 'linear', stops: Array.from({ length: 9 }, () => stop) }, 'between 2 and 8'],
      [{ kind: 'linear', stops: [stop, 1] }, 'background.stops[1] must be an object'],
      [
        { kind: 'linear', stops: [stop, { ...stop, at: 1 }] },
        'background.stops[1] contains unknown property',
      ],
      [
        { kind: 'linear', stops: [{ ...stop, offset: 0.5 }, stop] },
        'background.stops[1].offset must be between 0.5 and 1',
      ],
      [
        { kind: 'linear', stops: [stop, { offset: 1 }] },
        'background.stops[1].color must contain four channels',
      ],
      [
        { kind: 'linear', stops: [stop, { offset: 1, color: 'red' }] },
        'background.stops[1].color must be #RRGGBB',
      ],
      [
        // oxlint-disable-next-line unicorn/no-new-array -- a sparse colour on purpose.
        { kind: 'linear', stops: [stop, { offset: 1, color: new Array(4) }] },
        'background.stops[1].color must contain four channels',
      ],
    ] as const) {
      expect(() =>
        toImageRequestJson({ format: 'raw', background: value } as unknown as RenderImageOptions),
      ).toThrow(message);
    }
    expect(() =>
      toImageRequestJson({ format: 'raw', lineColor: background } as unknown as RenderImageOptions),
    ).toThrow('lineColor must contain four channels');
  });

  it('should serialize emitters and bloom and reject malformed values by name', () => {
    for (const bloom of [true, false, {}, { strength: 2, radius: 1 }] as const) {
      const emitters = { threshold: 1.5 };
      expect(parse(toImageRequestJson({ format: 'raw', emitters, bloom }))).toEqual({
        format: 'raw',
        emitters,
        bloom,
      });
      expect(
        parse(toImagesRequestJson({ format: 'raw', emitters, bloom, views: [{ id: 'front' }] })),
      ).toEqual({
        format: 'raw',
        emitters,
        bloom,
        views: [{ id: 'front' }],
      });
    }
    for (const [options, message] of [
      [{ emitters: null }, 'emitters must be an object'],
      [{ emitters: { threshold: -1 } }, 'emitters.threshold must be between 0 and 65504'],
      [{ emitters: { lights: 1 } }, 'emitters.lights must be a boolean or an object'],
      [{ emitters: { lights: { limit: 2 } } }, 'emitters.lights'],
      [{ emitters: { lights: { gain: 1001 } } }, 'emitters.lights.gain must be between 0 and 1000'],
      [{ emitters: { lights: { maxLights: 5 } } }, 'emitters.lights.maxLights must be between 0 and 4'],
      [{ emitters: { lights: { maxLights: 1.5 } } }, 'emitters.lights.maxLights must be a whole number'],
      [{ emitters: { lights: { patchDirectionality: 2 } } }, 'emitters.lights.patchDirectionality'],
      [{ bloom: null }, 'bloom must be a boolean or an object'],
      [{ bloom: 'on' }, 'bloom must be a boolean or an object'],
      [{ bloom: { strength: 4 } }, 'bloom.strength must be between 0 and 3'],
      [{ bloom: { radius: Number.NaN } }, 'bloom.radius'],
      [{ bloom: { threshold: 0 } }, 'bloom'],
    ] as const) {
      expect(() =>
        toImageRequestJson({ format: 'raw', ...options } as unknown as RenderImageOptions),
      ).toThrow(message);
    }
  });

  it('should serialize the ground with normalized colours and reject malformed parts by name', () => {
    const ground = {
      color: '#1B2230',
      shadow: { opacity: 0.5, gamma: 1 },
      contact: { opacity: 0.55 },
      light: { color: '#FFFFFF', opacity: 0.2 },
      occlusion: false,
      pool: { strength: 0.12 },
      grounded: 0.01,
      horizonFade: 6,
    } as const;
    const wire = {
      ...ground,
      color: [27 / 255, 34 / 255, 48 / 255, 1],
      light: { color: [1, 1, 1, 1], opacity: 0.2 },
    };
    expect(parse(toImageRequestJson({ format: 'raw', ground }))).toEqual({ format: 'raw', ground: wire });
    expect(parse(toImagesRequestJson({ format: 'raw', ground, views: [{ id: 'front' }] }))).toEqual({
      format: 'raw',
      ground: wire,
      views: [{ id: 'front' }],
    });
    for (const value of [true, false, {}, { light: true, pool: true }] as const) {
      expect(parse(toImageRequestJson({ format: 'raw', ground: value }))).toEqual({
        format: 'raw',
        ground: value,
      });
    }
    for (const [value, message] of [
      [null, 'ground must be a boolean or an object'],
      [{ size: 1 }, 'ground contains unknown property "size"'],
      [{ grounded: 2 }, 'ground.grounded must be between 0 and 1'],
      [{ horizonFade: 0 }, 'ground.horizonFade must be between 0.1 and 90'],
      [{ color: 'black' }, 'ground.color must be #RRGGBB'],
      [{ shadow: 1 }, 'ground.shadow must be a boolean or an object'],
      [{ shadow: { blur: 1 } }, 'ground.shadow contains unknown property "blur"'],
      [{ shadow: { gamma: 0 } }, 'ground.shadow.gamma must be between 0.1 and 10'],
      [{ contact: { opacity: 2 } }, 'ground.contact.opacity must be between 0 and 1'],
      [{ light: { color: [1, 1, 1] } }, 'ground.light.color must contain four channels'],
      [{ light: { falloff: 0 } }, 'ground.light.falloff must be between 0.01 and 100'],
      [{ occlusion: { upward: -1 } }, 'ground.occlusion.upward must be between 0 and 1'],
      [{ pool: { exposure: Number.NaN } }, 'ground.pool.exposure'],
    ] as const) {
      expect(() =>
        toImageRequestJson({ format: 'raw', ground: value } as unknown as RenderImageOptions),
      ).toThrow(message);
    }
  });

  it('should serialize point, spot and derived lights and reject malformed ones by name', () => {
    const lighting = {
      space: 'world',
      lights: [
        { direction: [0, 1, 0], color: [1, 1, 1] },
        { kind: 'directional', direction: [1, 0, 0], color: [1, 1, 1] },
        { kind: 'point', position: [0, 0, 2], color: [1, 0.5, 0], intensity: 40 },
        {
          kind: 'spot',
          position: [0, 2, 0],
          direction: [0, -1, 0],
          color: [1, 1, 1],
          intensity: 4,
          angle: 30,
          penumbra: 1,
        },
      ],
    } as const;
    for (const lights of [true, false, {}, { gain: 10, maxLights: 0, patchDirectionality: 1 }] as const) {
      const emitters = { lights };
      expect(parse(toImageRequestJson({ format: 'raw', lighting, emitters }))).toEqual({
        format: 'raw',
        lighting,
        emitters,
      });
    }
    const point = { kind: 'point', position: [0, 0, 0], color: [1, 1, 1], intensity: 1 } as const;
    const directional = { direction: [0, 1, 0], color: [1, 1, 1] } as const;
    for (const [lights, message] of [
      [[{ ...point, kind: 'area' }], 'lighting.lights[0].kind must be directional, point or spot'],
      [[{ ...point, direction: [0, 0, 1] }], 'lighting.lights[0]'],
      [
        [{ ...point, position: [0, Number.NaN, 0] }],
        'lighting.lights[0].position must contain three finite numbers',
      ],
      [[{ ...point, intensity: -1 }], 'lighting.lights[0].intensity must be between 0 and 1000000000'],
      [[{ ...point, color: [1, 1, 33] }], 'lighting.lights[0].color'],
      [
        [{ ...point, kind: 'spot', direction: [0, 0, 0] }],
        'lighting.lights[0].direction must not be zero length',
      ],
      [
        [{ ...point, kind: 'spot', direction: [0, 0, 1], angle: 91 }],
        'lighting.lights[0].angle must be between 1 and 90',
      ],
      [[{ ...point, kind: 'spot', direction: [0, 0, 1], penumbra: 2 }], 'lighting.lights[0].penumbra'],
      [
        Array.from({ length: 5 }, () => point),
        'lighting.lights must contain at most 4 point and spot lights',
      ],
      [Array.from({ length: 8 }, () => directional), 'at most 7 lights beside the headlamp'],
    ] as const) {
      expect(() =>
        toImageRequestJson({
          format: 'raw',
          lighting: { headlamp: {}, lights },
        } as unknown as RenderImageOptions),
      ).toThrow(message);
    }
    // Four point lights fit beside a full set of directional lights.
    expect(() =>
      toImageRequestJson({
        format: 'raw',
        lighting: { lights: [...Array.from({ length: 8 }, () => directional), point, point, point, point] },
      }),
    ).not.toThrow();
  });

  it('should serialize every tone mapping operator and reject unknown ones by name', () => {
    for (const toneMapping of ['neutral', 'aces', 'linear', 'none'] as const) {
      expect(parse(toImageRequestJson({ format: 'raw', toneMapping }))).toEqual({
        format: 'raw',
        toneMapping,
      });
      expect(parse(toImagesRequestJson({ format: 'raw', toneMapping, views: [{ id: 'front' }] }))).toEqual({
        format: 'raw',
        toneMapping,
        views: [{ id: 'front' }],
      });
    }
    for (const invalid of ['agx', 'ACES', null, 1]) {
      expect(() =>
        toImageRequestJson({ format: 'raw', toneMapping: invalid } as unknown as RenderImageOptions),
      ).toThrow('toneMapping must be neutral or aces or linear or none');
    }
  });

  it('should serialize the GTAO controls and name each one it rejects', () => {
    const ao = {
      falloffEndRatio: 4,
      falloffRange: 0.5,
      denoiseDepthTolerance: 0.5,
      samples: 30,
      resolutionScale: 1,
    };
    expect(parse(toImageRequestJson({ format: 'raw', ao }))).toEqual({ format: 'raw', ao });
    expect(parse(toImagesRequestJson({ format: 'raw', ao, views: [{ id: 'front' }] }))).toEqual({
      format: 'raw',
      ao,
      views: [{ id: 'front' }],
    });
    for (const [invalid, message] of [
      [{ falloffEndRatio: 0 }, 'ao.falloffEndRatio must be between 0.1 and 100'],
      [{ falloffEndRatio: Number.POSITIVE_INFINITY }, 'ao.falloffEndRatio'],
      [{ falloffRange: 0 }, 'ao.falloffRange must be between 0.01 and 1'],
      [{ denoiseDepthTolerance: 11 }, 'ao.denoiseDepthTolerance must be between 0.01 and 10'],
      [{ samples: 0 }, 'ao.samples must be between 1 and 64'],
      [{ samples: 65 }, 'ao.samples must be between 1 and 64'],
      [{ samples: 16.5 }, 'ao.samples must be an integer'],
      [{ resolutionScale: 0.2 }, 'ao.resolutionScale must be between 0.25 and 1'],
      [{ resolutionScale: '0.5' }, 'ao.resolutionScale'],
    ] as const) {
      expect(() => toImageRequestJson({ format: 'raw', ao: invalid } as RenderImageOptions)).toThrow(message);
    }
  });

  // render-core derives the caller's right as `up × forward`, which makes
  // `(right, up, forward)` right-handed for every non-collinear pair, so it
  // accepts all 24 of them. The TS mirror once rejected half of them as
  // "left-handed"; a request valid on one side has to be valid on both.
  it('should accept every one of the 24 non-collinear signed axis pairs', () => {
    const axes = ['+x', '-x', '+y', '-y', '+z', '-z'] as const;
    const pairs = axes.flatMap((up) =>
      axes.filter((forward) => forward.slice(1) !== up.slice(1)).map((forward) => ({ up, forward })),
    );
    expect(pairs).toHaveLength(24);
    for (const world of pairs) {
      expect(parse(toImageRequestJson({ format: 'png', world }))).toMatchObject({ world });
    }
    // Divergence D2: the exact pair the TS mirror used to reject on its own.
    expect(pairs).toContainEqual({ up: '+z', forward: '+y' });
    // A world may also declare only its unit, leaving both axes at the glTF
    // defaults — that is the pair supplied together, as neither.
    expect(parse(toImageRequestJson({ format: 'png', world: { unit: 'millimeter' } }))).toMatchObject({
      world: { unit: 'millimeter' },
    });
  });

  it('should reject invalid, half-declared, and per-view worlds', () => {
    const invalid: readonly (readonly [unknown, string])[] = [
      [null, 'world must be an object'],
      [{ north: '+z' }, 'world contains unknown property "north"'],
      [{ up: 'z' }, 'world.up must be +x or -x or +y or -y or +z or -z'],
      [{ up: null }, 'world.up must be +x or -x or +y or -y or +z or -z'],
      [{ forward: null }, 'world.forward must be +x or -x or +y or -y or +z or -z'],
      [{ forward: '+x', unit: 'inch' }, 'world.unit must be meter or millimeter'],
      // Divergence D1: render-core requires the pair together, so a lone axis
      // is the pair error, not a same-axis or handedness complaint.
      [{ up: '+z' }, 'world.up and world.forward must be provided together'],
      [{ up: '-x' }, 'world.up and world.forward must be provided together'],
      [{ forward: '+x' }, 'world.up and world.forward must be provided together'],
      [{ up: '+z', forward: '-z' }, 'world.up and world.forward must name different axes'],
    ];
    for (const [world, message] of invalid) {
      expect(() => toImageRequestJson({ format: 'png', world } as unknown as RenderImageOptions)).toThrow(
        message,
      );
    }
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        views: [{ id: 'front', world: { up: '+y', forward: '+z' } }],
      } as unknown as RenderImagesOptions),
    ).toThrow('views[0].world is not allowed; world is shared by every view');
  });

  it('should reject invalid presentation state at its exact path', () => {
    const invalid: readonly (readonly [Record<string, unknown>, string])[] = [
      [{ surfaces: 'yes' }, 'surfaces must be a boolean'],
      [{ lines: 1 }, 'lines must be a boolean'],
      [{ visiblePrimitives: {} }, 'visiblePrimitives must be an array'],
      [{ visiblePrimitives: [null] }, 'visiblePrimitives[0] must be an object'],
      [
        { visiblePrimitives: [{ nodeIndex: 0, meshIndex: 0, primitiveIndex: -1 }] },
        'visiblePrimitives[0] indices must be non-negative safe integers',
      ],
      [
        {
          visiblePrimitives: [
            { nodeIndex: 0, meshIndex: 0, primitiveIndex: 0 },
            { nodeIndex: 0, meshIndex: 0, primitiveIndex: 0 },
          ],
        },
        'visiblePrimitives[1] duplicates an earlier primitive reference',
      ],
      [{ sections: null }, 'sections must be an object'],
      [{ sections: { planes: [] } }, 'sections.planes must contain between 1 and 8 planes'],
      [{ sections: { planes: [null] } }, 'sections.planes[0] must be an object'],
      [
        { sections: { planes: Array.from({ length: 9 }, () => ({ point: [0, 0, 0], normal: [1, 0, 0] })) } },
        'sections.planes must contain between 1 and 8 planes',
      ],
      [
        { sections: { planes: [{ point: [0, 0, 0], normal: [0, 0, 0] }] } },
        'sections.planes[0].normal must not be zero length',
      ],
      [
        { sections: { planes: [{ point: [0, 0, Number.NaN], normal: [1, 0, 0] }] } },
        'sections.planes[0].point must contain three finite numbers',
      ],
      [
        { sections: { planes: [{ point: [0, 0, 0], normal: [1, 0, 0] }], clipSurfaces: 'yes' } },
        'sections.clipSurfaces must be a boolean',
      ],
    ];
    for (const [presentation, message] of invalid) {
      expect(() => toImageRequestJson({ format: 'png', ...presentation })).toThrow(message);
    }
  });

  it('should serialize ordered plural views and shared settings', () => {
    expect(
      parse(
        toImagesRequestJson({
          format: 'png',
          views: [
            {
              id: 'front',
              label: 'Front',
              camera: {
                framing: 'fit',
                direction: [0, 0, 1],
                up: [0, 1, 0],
                projection: { kind: 'orthographic' },
              },
            },
            { id: 'top', label: 'Top' },
          ],
        }),
      ),
    ).toEqual({
      format: 'png',
      views: [
        {
          id: 'front',
          label: 'Front',
          camera: {
            framing: 'fit',
            direction: [0, 0, 1],
            up: [0, 1, 0],
            projection: { kind: 'orthographic' },
          },
        },
        { id: 'top', label: 'Top' },
      ],
    });
  });

  it('should reject invalid values and unknown keys', () => {
    const invalid: unknown[] = [
      null,
      [],
      { format: 'gif' },
      { format: 'png', width: 15 },
      { format: 'png', width: 8193 },
      { format: 'png', height: 8193 },
      { format: 'png', quality: -0.1 },
      { format: 'png', lineWidth: 0.2 },
      { format: 'png', margin: 0.6 },
      { format: 'png', phi: Number.NaN },
      { format: 'png', theta: 'north' },
      { format: 'png', up: 'north' },
      { format: 'png', projection: 'parallel' },
      { format: 'png', background: '#fff' },
      { format: 'png', background: 0 },
      { format: 'png', background: [0, 0, 0] },
      { format: 'png', background: [0, 0, 0, '1'] },
      { format: 'png', background: [0, 0, 0, Number.NaN] },
      { format: 'png', background: [0, 0, 0, -0.1] },
      { format: 'png', background: [0, 0, 0, 1.1] },
      { format: 'png', axes: 'yes' },
      { format: 'png', scaleBar: 'yes' },
      { format: 'png', scaleBar: true, width: 191 },
      { format: 'png', label: 1 },
      { format: 'png', label: ' ' },
      { format: 'png', label: 'x'.repeat(65) },
      { format: 'png', label: 'snowman ☃' },
      { format: 'png', extra: true },
    ];
    for (const options of invalid) {
      expect(() => toImageRequestJson(options as RenderImageOptions)).toThrow(TypeError);
    }
  });

  it('should reject invalid plural views', () => {
    const invalid = [
      null,
      [],
      [null],
      [{ id: 1 }],
      [{ id: '../front' }],
      [{ id: 'front' }, { id: 'front' }],
      [{ id: 'front', zoom: 2 }],
      [{ id: 'front', camera: { framing: 'fit', direction: [0, 0, 0] } }],
    ];
    for (const views of invalid) {
      expect(() => toImagesRequestJson({ format: 'png', views } as unknown as RenderImagesOptions)).toThrow(
        TypeError,
      );
    }
    expect(() => toImagesRequestJson(null as unknown as RenderImagesOptions)).toThrow(
      'options must be an object',
    );
  });

  it('should serialize every fitted and fixed camera projection arm', () => {
    const cameras = [
      {
        framing: 'fit',
        direction: [1, -1, 1],
        up: [0, 0, 1],
        margin: 0.2,
        projection: { kind: 'perspective', verticalFieldOfView: 60 },
      },
      {
        framing: 'fit',
        projection: { kind: 'orthographic' },
      },
      {
        framing: 'fixed',
        position: [4, 3, 2],
        target: [1, 0, -1],
        up: [0, 0, 1],
        projection: { kind: 'perspective', verticalFieldOfView: 35, zoom: 2 },
        clipping: { near: 0.05, far: 500 },
      },
      {
        framing: 'fixed',
        position: [0, 0, 10],
        target: [0, 0, 0],
        up: [0, 1, 0],
        projection: { kind: 'orthographic', verticalSpan: 20 },
      },
    ] as const;

    for (const camera of cameras) {
      expect(parse(toImageRequestJson({ format: 'png', camera }))['camera']).toEqual(camera);
    }
  });

  it('should reject invalid cameras with a precise nested path', () => {
    const invalid: readonly (readonly [unknown, string])[] = [
      [null, 'camera must be an object'],
      [{}, 'camera.framing must be fit or fixed'],
      [{ framing: 'orbit' }, 'camera.framing must be fit or fixed'],
      [{ framing: 'fit', direction: [0, 0, 0] }, 'camera.direction must not be zero length'],
      [{ framing: 'fit', up: [0, 0, 0] }, 'camera.up must not be zero length'],
      [
        { framing: 'fit', direction: [Number.NaN, 1, 0] },
        'camera.direction must contain three finite numbers',
      ],
      [
        { framing: 'fit', projection: { kind: 'perspective', zoom: 2 } },
        'camera.projection contains unknown property "zoom"',
      ],
      [
        { framing: 'fit', projection: { kind: 'panoramic' } },
        'camera.projection.kind must be perspective or orthographic',
      ],
      [{ framing: 'fit', projection: 'perspective' }, 'camera.projection must be an object'],
      [
        { framing: 'fixed', position: [0, 0, 0], target: [0, 0, 0], up: [0, 1, 0] },
        'camera.position and camera.target must not coincide',
      ],
      [
        { framing: 'fixed', position: [0, 0, 1], target: [0, 0, 0], up: [0, 0, 0] },
        'camera.up must not be zero length',
      ],
      [
        {
          framing: 'fixed',
          position: [0, 0, 1],
          target: [0, 0, 0],
          up: [0, 1, 0],
          projection: { kind: 'perspective', verticalFieldOfView: 180 },
        },
        'camera.projection.verticalFieldOfView must be between 1 and 179',
      ],
      [
        {
          framing: 'fixed',
          position: [0, 0, 1],
          target: [0, 0, 0],
          up: [0, 1, 0],
          projection: { kind: 'orthographic' },
        },
        'camera.projection.verticalSpan must be a finite number',
      ],
      [
        {
          framing: 'fixed',
          position: [0, 0, 1],
          target: [0, 0, 0],
          up: [0, 1, 0],
          projection: { kind: 'orthographic', verticalSpan: 0 },
        },
        'camera.projection.verticalSpan must be greater than 0',
      ],
      [
        {
          framing: 'fixed',
          position: [0, 0, 1],
          target: [0, 0, 0],
          up: [0, 1, 0],
          clipping: { near: 1, far: 1 },
        },
        'camera.clipping.far must be greater than camera.clipping.near',
      ],
      [
        {
          framing: 'fixed',
          position: [0, 0, 1],
          target: [0, 0, 0],
          up: [0, 1, 0],
          clipping: null,
        },
        'camera.clipping must be an object',
      ],
      [
        {
          framing: 'fixed',
          position: [0, 0, 1],
          target: [0, 0, 0],
          up: [0, 1, 0],
          clipping: { near: 0, far: 1 },
        },
        'camera.clipping.near must be greater than 0',
      ],
    ];
    for (const [camera, message] of invalid) {
      expect(() => toImageRequestJson({ format: 'png', camera } as unknown as RenderImageOptions)).toThrow(
        message,
      );
    }
  });

  // render-core substitutes a declared-world axis for an `up` that is
  // collinear with the view, so the facade forwards those requests rather than
  // deciding the pair names no camera.
  it('should forward a camera whose up is collinear with its direction', () => {
    const world = { up: '+z', forward: '-y' } as const;
    const camera = (value: unknown): unknown =>
      parse(toImageRequestJson({ format: 'png', world, camera: value } as unknown as RenderImageOptions))[
        'camera'
      ];

    // A fitted direction on the declared pole, where an omitted up sits.
    for (const direction of [
      [0, 0, 1],
      [0, 0, -1],
    ]) {
      expect(camera({ framing: 'fit', direction })).toEqual({ framing: 'fit', direction });
    }
    // An explicit pair that contradicts itself, for either framing.
    const fit = { framing: 'fit', direction: [0, 2, 0], up: [0, 3, 0] };
    expect(camera(fit)).toEqual(fit);
    const fixed = { framing: 'fixed', position: [0, 0, 1], target: [0, 0, 0], up: [0, 0, 1] };
    expect(camera(fixed)).toEqual(fixed);
    // And in the glTF default world, through the plural surface's views.
    expect(
      parse(
        toImagesRequestJson({
          format: 'png',
          views: [{ id: 'top', camera: { framing: 'fit', direction: [0, 1, 0] } }],
        } as unknown as RenderImagesOptions),
      ),
    ).toMatchObject({ views: [{ id: 'top' }] });
  });

  it('should name the replacement for removed angle and axis fields', () => {
    for (const removed of ['phi', 'theta', 'up', 'projection', 'margin']) {
      expect(() =>
        toImageRequestJson({ format: 'png', [removed]: 1 } as unknown as RenderImageOptions),
      ).toThrow(`options.${removed} was removed; use options.camera`);
      expect(() =>
        toImagesRequestJson({
          format: 'png',
          views: [{ id: 'front', [removed]: 1 }],
        } as unknown as RenderImagesOptions),
      ).toThrow(`views[0].${removed} was removed; use views[0].camera`);
    }
  });

  it('should normalize opaque hex and preserve tuple backgrounds', () => {
    expect(parse(toImageRequestJson({ format: 'png', background: '#0080FF' }))['background']).toEqual([
      0,
      128 / 255,
      1,
      1,
    ]);
    expect(parse(toImageRequestJson({ format: 'png', background: [0, 0.25, 0.5, 1] }))['background']).toEqual(
      [0, 0.25, 0.5, 1],
    );
  });

  it('should serialize the studio preset and omit lighting when it is absent', () => {
    expect(parse(toImageRequestJson({ format: 'png', lighting: 'studio' }))).toEqual({
      format: 'png',
      lighting: 'studio',
    });
    expect(parse(toImageRequestJson({ format: 'png' }))).toEqual({ format: 'png' });
  });

  it('should serialize a rig verbatim and drop its unset fields', () => {
    expect(
      parse(
        toImagesRequestJson({
          format: 'png',
          lighting: {
            lights: [
              { direction: [-0.45, 0.61, 0.63], color: [2.09, 2.09, 2.09] },
              { direction: [0.45, -0.61, -0.63], color: [1.45, 1.42, 1.38] },
            ],
            ambient: 0,
            environment: 'none',
            space: 'world',
            exposure: 0.01,
          },
          views: [{ id: 'front' }],
        }),
      )['lighting'],
    ).toEqual({
      lights: [
        { direction: [-0.45, 0.61, 0.63], color: [2.09, 2.09, 2.09] },
        { direction: [0.45, -0.61, -0.63], color: [1.45, 1.42, 1.38] },
      ],
      ambient: 0,
      environment: 'none',
      space: 'world',
      exposure: 0.01,
    });
    expect(parse(toImageRequestJson({ format: 'png', lighting: { lights: [] } }))['lighting']).toEqual({
      lights: [],
    });
  });

  it('should serialize the headlamp and an analytic environment verbatim', () => {
    const lighting = {
      headlamp: { intensity: 0, rightOffset: -2, upOffset: 0.5 },
      lights: Array.from({ length: 8 }, () => ({ direction: [0, 1, 0], color: [1, 1, 1] }) as const),
      environment: {
        intensity: 0.5,
        space: 'view',
        surround: { zenith: 1.2, horizon: 0.45, nadir: 0.15 },
        cards: [
          {
            direction: [0.47, 0.574, 0.671],
            size: [20, 24],
            radiance: 30,
            roundness: 0.2,
            featherDegrees: 1.5,
          },
          {
            direction: [0, 1, 0],
            size: [0.1, 170],
            radiance: 4096,
            roundness: 1,
            featherDegrees: 45,
            rollDegrees: -30,
          },
        ],
      },
    } as const;
    // A switched-off headlamp frees its slot for an eighth light.
    expect(parse(toImageRequestJson({ format: 'png', lighting }))['lighting']).toEqual(lighting);
    expect(
      parse(toImageRequestJson({ format: 'png', lighting: { headlamp: {}, environment: { cards: [] } } }))[
        'lighting'
      ],
    ).toEqual({ headlamp: {}, environment: { cards: [] } });
    expect(parse(toImageRequestJson({ format: 'png', lighting: {} }))['lighting']).toEqual({});
    for (const environment of [
      'room',
      'studio',
      { preset: 'room', intensity: 2 },
      { preset: 'studio', space: 'view' },
      { surround: { zenith: 1, horizon: 0, nadir: 0 } },
    ] as const) {
      expect(parse(toImageRequestJson({ format: 'png', lighting: { environment } }))['lighting']).toEqual({
        environment,
      });
    }
  });

  it('should reject invalid lighting with a precise path', () => {
    const light = { direction: [0, 1, 0], color: [1, 1, 1] } as const;
    const card = { direction: [1, 1, 1], size: [20, 24], radiance: 30 } as const;
    const surround = { zenith: 1, horizon: 0.5, nadir: 0.1 } as const;
    const invalid: readonly (readonly [unknown, string])[] = [
      ['sunset', 'lighting must be studio or a rig object'],
      [42, 'lighting must be studio or a rig object'],
      [{ lights: [], glow: 1 }, 'lighting contains unknown property "glow"'],
      [{ lights: 'all' }, 'lighting.lights must be an array'],
      [{ lights: Array.from({ length: 9 }, () => light) }, 'lighting.lights must contain at most 8 lights'],
      [{ lights: [null] }, 'lighting.lights[0] must be an object'],
      [{ lights: [{ ...light, intensity: 2 }] }, 'lighting.lights[0] contains unknown property "intensity"'],
      [
        { lights: [{ ...light, direction: 'up' }] },
        'lighting.lights[0].direction must contain three finite numbers',
      ],
      [
        { lights: [{ ...light, direction: [0, 1] }] },
        'lighting.lights[0].direction must contain three finite numbers',
      ],
      [
        { lights: [{ ...light, direction: [0, 1, 'z'] }] },
        'lighting.lights[0].direction must contain three finite numbers',
      ],
      [
        { lights: [{ ...light, direction: [0, Number.NaN, 1] }] },
        'lighting.lights[0].direction must contain three finite numbers',
      ],
      [
        { lights: [{ ...light, direction: [0, 0, 0] }] },
        'lighting.lights[0].direction must not be zero length',
      ],
      [
        { lights: [light, { ...light, color: [1, 1] }] },
        'lighting.lights[1].color must contain three channels between 0 and 32',
      ],
      [
        { lights: [{ ...light, color: [-1, 1, 1] }] },
        'lighting.lights[0].color must contain three channels between 0 and 32',
      ],
      [
        { lights: [{ ...light, color: [1, 33, 1] }] },
        'lighting.lights[0].color must contain three channels between 0 and 32',
      ],
      [{ lights: [], ambient: 4.1 }, 'lighting.ambient must be between 0 and 4'],
      [{ lights: [], ambient: 'dim' }, 'lighting.ambient must be a finite number'],
      [{ lights: [], exposure: 0 }, 'lighting.exposure must be between 0.01 and 16'],
      [
        { lights: [], environment: 'sunset' },
        'lighting.environment must be studio, room, none or an environment object',
      ],
      [
        { headlamp: {}, lights: Array.from({ length: 8 }, () => light) },
        'lighting.lights must contain at most 7 lights beside the headlamp',
      ],
      [{ headlamp: 'on' }, 'lighting.headlamp must be an object'],
      [{ headlamp: { leftOffset: 1 } }, 'lighting.headlamp contains unknown property "leftOffset"'],
      [{ headlamp: { intensity: 33 } }, 'lighting.headlamp.intensity must be between 0 and 32'],
      [{ headlamp: { rightOffset: 65 } }, 'lighting.headlamp.rightOffset must be between -64 and 64'],
      [{ headlamp: { upOffset: Number.NaN } }, 'lighting.headlamp.upOffset must be a finite number'],
      [{ environment: { glow: 1 } }, 'lighting.environment contains unknown property "glow"'],
      [
        { environment: { preset: 'room', intensity: 17 } },
        'lighting.environment.intensity must be between 0 and 16',
      ],
      // An object without content no longer means the room by omission.
      [{ environment: { intensity: 1 } }, 'lighting.environment must state its content'],
      [{ environment: {} }, 'lighting.environment must state its content'],
      [{ environment: { preset: 'sunset' } }, 'lighting.environment.preset must be studio or room'],
      [
        { environment: { preset: 'room', cards: [] } },
        'lighting.environment.preset cannot be combined with surround or cards',
      ],
      [
        { environment: { preset: 'room', surround } },
        'lighting.environment.preset cannot be combined with surround or cards',
      ],
      [{ environment: { preset: 'room', space: 'world' } }, 'lighting.environment.space must be view'],
      [{ environment: { surround: 1 } }, 'lighting.environment.surround must be an object'],
      [
        { environment: { surround: { ...surround, sky: 1 } } },
        'lighting.environment.surround contains unknown property "sky"',
      ],
      [
        { environment: { surround: { zenith: 1, horizon: 1 } } },
        'lighting.environment.surround.nadir must be a finite number',
      ],
      [
        { environment: { surround: { ...surround, zenith: 4097 } } },
        'lighting.environment.surround.zenith must be between 0 and 4096',
      ],
      [{ environment: { cards: {} } }, 'lighting.environment.cards must be an array'],
      [
        { environment: { cards: Array.from({ length: 17 }, () => card) } },
        'lighting.environment.cards must contain at most 16 cards',
      ],
      [{ environment: { cards: [null] } }, 'lighting.environment.cards[0] must be an object'],
      [
        { environment: { cards: [{ ...card, form: 'circle' }] } },
        'lighting.environment.cards[0] contains unknown property "form"',
      ],
      [
        { environment: { cards: [{ position: [1, 1, 1], size: [1, 1], intensity: 1 }] } },
        'lighting.environment.cards[0] contains unknown property "position"',
      ],
      [
        { environment: { cards: [card, { ...card, direction: [0, 0] }] } },
        'lighting.environment.cards[1].direction must contain three finite numbers',
      ],
      [
        { environment: { cards: [{ ...card, direction: [0, 0, 0] }] } },
        'lighting.environment.cards[0].direction must not be zero length',
      ],
      [
        { environment: { cards: [{ ...card, size: [20, 0.05] }] } },
        'lighting.environment.cards[0].size must contain two numbers between 0.1 and 170 degrees',
      ],
      [
        { environment: { cards: [{ ...card, size: [171, 20] }] } },
        'lighting.environment.cards[0].size must contain two numbers between 0.1 and 170 degrees',
      ],
      [
        { environment: { cards: [{ ...card, size: [20] }] } },
        'lighting.environment.cards[0].size must contain two numbers between 0.1 and 170 degrees',
      ],
      [
        // eslint-disable-next-line no-sparse-arrays -- a hole must fail, not be skipped
        { environment: { cards: [{ ...card, size: [20, ,] }] } },
        'lighting.environment.cards[0].size must contain two numbers between 0.1 and 170 degrees',
      ],
      [
        // eslint-disable-next-line no-sparse-arrays -- a hole must fail, not be skipped
        { environment: { cards: [{ ...card, direction: [0, , 1] }] } },
        'lighting.environment.cards[0].direction must contain three finite numbers',
      ],
      [
        { environment: { cards: [{ ...card, direction: [0, 0, 1e-50] }] } },
        'lighting.environment.cards[0].direction must not be zero length',
      ],
      [
        { environment: { cards: [{ ...card, direction: [0, 0, 1e39] }] } },
        'lighting.environment.cards[0].direction must contain three numbers within single precision',
      ],
      [
        { environment: { cards: [{ ...card, radiance: 4097 }] } },
        'lighting.environment.cards[0].radiance must be between 0 and 4096',
      ],
      [
        { environment: { cards: [{ ...card, roundness: 1.5 }] } },
        'lighting.environment.cards[0].roundness must be between 0 and 1',
      ],
      [
        { environment: { cards: [{ ...card, featherDegrees: 46 }] } },
        'lighting.environment.cards[0].featherDegrees must be between 0 and 45',
      ],
      [
        { environment: { cards: [{ ...card, rollDegrees: Number.POSITIVE_INFINITY }] } },
        'lighting.environment.cards[0].rollDegrees must be a finite number',
      ],
      [{ lights: [], space: 'screen' }, 'lighting.space must be view or world'],
    ];
    for (const [lighting, message] of invalid) {
      const options = { format: 'png', lighting } as unknown as RenderImageOptions;
      expect(() => toImageRequestJson(options)).toThrow(TypeError);
      expect(() => toImageRequestJson(options)).toThrow(message);
    }
    // Any nonzero direction representable in single precision is a direction.
    for (const direction of [
      [0, 0, 1e-7],
      [0, 0, 1e-30],
      [0, 0, 1e20],
    ]) {
      const options = {
        format: 'png',
        lighting: { environment: { cards: [{ ...card, direction }] } },
      } as unknown as RenderImageOptions;
      expect(() => toImageRequestJson(options)).not.toThrow();
    }
  });

  it('should serialize per-view output overrides and the timings flag', () => {
    expect(
      parse(
        toImagesRequestJson({
          format: 'webp',
          quality: 0.9,
          lineWidth: 0.75,
          timings: true,
          views: [
            { id: 'card' },
            { id: 'og', width: 1536, height: 804 },
            { id: 'hero', format: 'png' },
            { id: 'exact', quality: 1 },
          ],
        }),
      ),
    ).toEqual({
      format: 'webp',
      quality: 0.9,
      lineWidth: 0.75,
      timings: true,
      views: [
        { id: 'card' },
        { id: 'og', width: 1536, height: 804 },
        { id: 'hero', format: 'png' },
        { id: 'exact', quality: 1 },
      ],
    });
  });

  it('should serialize selected views and reject malformed refs or selected sections', () => {
    const first = { nodeIndex: 0, meshIndex: 0, primitiveIndex: 0 };
    const second = { nodeIndex: 1, meshIndex: 1, primitiveIndex: 0 };
    expect(
      parse(
        toImagesRequestJson({
          format: 'png',
          visiblePrimitives: [first],
          views: [
            { id: 'inherited' },
            { id: 'other', visiblePrimitives: [second] },
            { id: 'empty', visiblePrimitives: [] },
          ],
        }),
      )['views'],
    ).toEqual([
      { id: 'inherited' },
      { id: 'other', visiblePrimitives: [second] },
      { id: 'empty', visiblePrimitives: [] },
    ]);
    expect(() =>
      toImagesRequestJson({ format: 'png', views: [{ id: 'bad', visiblePrimitives: [first, first] }] }),
    ).toThrow('views[0].visiblePrimitives[1] duplicates an earlier primitive reference');
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        sections: { planes: [{ point: [0, 0, 0], normal: [1, 0, 0] }] },
        views: [{ id: 'empty', visiblePrimitives: [] }],
      }),
    ).toThrow('views[0]: per-view visiblePrimitives with sections is unsupported');
  });

  it('should reject invalid per-view overrides and timings values by path', () => {
    const cases: readonly (readonly [Record<string, unknown>, string])[] = [
      [{ id: 'front', width: 15 }, 'views[0].width must be between 16 and 8192'],
      [{ id: 'front', height: 8193 }, 'views[0].height must be between 16 and 8192'],
      [{ id: 'front', format: 'gif' }, 'views[0].format must be png, webp, jpeg, jpg, or raw'],
      [{ id: 'front', quality: 1.5 }, 'views[0].quality must be between 0 and 1'],
    ];
    for (const [view, message] of cases) {
      expect(() =>
        toImagesRequestJson({ format: 'png', views: [view] } as unknown as RenderImagesOptions),
      ).toThrow(message);
    }
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        axes: true,
        views: [{ id: 'front', width: 191 }],
      } as unknown as RenderImagesOptions),
    ).toThrow('views[0]: annotated images must be at least 192x192');
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        timings: 'yes',
        views: [{ id: 'front' }],
      } as unknown as RenderImagesOptions),
    ).toThrow('timings must be a boolean');
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        profile: true,
        views: [{ id: 'front' }],
      } as unknown as RenderImagesOptions),
    ).toThrow('options contains unknown property "profile"');
  });

  it('should judge annotated dimensions per view, not against the shared pair', () => {
    // The shared pair is a default for views that inherit it; a view that
    // overrides both is the size that gets rendered and annotated.
    expect(
      parse(
        toImagesRequestJson({
          format: 'png',
          axes: true,
          width: 128,
          height: 128,
          views: [{ id: 'front', width: 512, height: 512 }],
        }),
      )['width'],
    ).toBe(128);
    // A view that inherits the small shared pair still fails on its own size.
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        axes: true,
        width: 128,
        height: 128,
        views: [{ id: 'front' }],
      }),
    ).toThrow('views[0]: annotated images must be at least 192x192');
  });

  it('should carry the raised section-plane limit of eight', () => {
    const planes: readonly [RenderSectionPlane, ...RenderSectionPlane[]] = [
      { point: [0, 0, 0], normal: [1, 0, 0] },
      { point: [0, 0, 0], normal: [-1, 0, 0] },
      { point: [0, 0, 0], normal: [0, 1, 0] },
      { point: [0, 0, 0], normal: [0, -1, 0] },
      { point: [0, 0, 0], normal: [0, 0, 1] },
      { point: [0, 0, 0], normal: [0, 0, -1] },
      { point: [1, 1, 1], normal: [1, 1, 1] },
      { point: [-1, -1, -1], normal: [-1, -1, -1] },
    ];
    expect(parse(toImageRequestJson({ format: 'png', sections: { planes } }))['sections']).toEqual({
      planes,
    });
  });

  it('should serialize a raw request and a raw per-view override', () => {
    expect(parse(toImageRequestJson({ format: 'raw', width: 640, height: 480 }))).toEqual({
      format: 'raw',
      width: 640,
      height: 480,
    });
    expect(
      parse(
        toImagesRequestJson({
          format: 'webp',
          views: [{ id: 'thumb' }, { id: 'frame', format: 'raw' }],
        }),
      )['views'],
    ).toEqual([{ id: 'thumb' }, { id: 'frame', format: 'raw' }]);
  });
});

describe('label presence as the annotation switch', () => {
  it('should draw a label from its presence alone', () => {
    expect(parse(toImageRequestJson({ format: 'png', label: 'gear' }))).toEqual({
      format: 'png',
      label: 'gear',
    });
    expect(() => toImageRequestJson({ format: 'png', label: 'gear', width: 191 })).toThrow(
      'annotated images must be at least 192x192',
    );
    expect(() =>
      toImagesRequestJson({
        format: 'png',
        views: [{ id: 'front', label: 'Front', width: 191 }],
      }),
    ).toThrow('views[0]: annotated images must be at least 192x192');
  });

  it('should leave an unlabelled view unannotated beside a labelled one', () => {
    expect(
      parse(
        toImagesRequestJson({
          format: 'png',
          views: [
            { id: 'front', label: 'Front' },
            { id: 'thumb', width: 64, height: 64 },
          ],
        }),
      )['views'],
    ).toEqual([
      { id: 'front', label: 'Front' },
      { id: 'thumb', width: 64, height: 64 },
    ]);
  });
});

// An independent oracle for the basis the helpers are supposed to build, so
// the property tests below are not checking the implementation against itself.
const axisVector = (axis: RenderWorldAxis): RenderVector3 => {
  const sign = axis.startsWith('+') ? 1 : -1;
  return [axis.endsWith('x') ? sign : 0, axis.endsWith('y') ? sign : 0, axis.endsWith('z') ? sign : 0];
};

const signedAxes: readonly RenderWorldAxis[] = ['+x', '-x', '+y', '-y', '+z', '-z'];

const legalWorlds: readonly Required<Pick<RenderWorld, 'up' | 'forward'>>[] = signedAxes.flatMap((up) =>
  signedAxes.filter((forward) => forward.slice(1) !== up.slice(1)).map((forward) => ({ up, forward })),
);

const expectVectorClose = (actual: RenderVector3, expected: RenderVector3): void => {
  for (const [index, component] of expected.entries()) {
    expect(actual[index]).toBeCloseTo(component, 9);
  }
};

describe('orbit angle conversion', () => {
  it('should place azimuth zero on world.forward and turn toward the caller right', () => {
    for (const world of legalWorlds) {
      const forward = axisVector(world.forward);
      const up = axisVector(world.up);
      const right: RenderVector3 = [
        up[1] * forward[2] - up[2] * forward[1],
        up[2] * forward[0] - up[0] * forward[2],
        up[0] * forward[1] - up[1] * forward[0],
      ];
      expectVectorClose(directionFromOrbit({ azimuth: 0, elevation: 0 }, world), forward);
      expectVectorClose(directionFromOrbit({ azimuth: 90, elevation: 0 }, world), right);
      expectVectorClose(directionFromOrbit({ azimuth: 0, elevation: 90 }, world), up);
    }
  });

  // The load-bearing property: every legal world, every angle off the poles.
  it('should round-trip every angle through all 24 legal worlds', () => {
    const azimuths = [-179.9, -135, -90, -45, -0.5, 0, 17.25, 45, 90, 135, 180];
    const elevations = [-89.5, -60, -30, -1, 0, 12.5, 30, 60, 89.5];
    for (const world of [undefined, ...legalWorlds]) {
      for (const azimuth of azimuths) {
        for (const elevation of elevations) {
          const orbit: RenderOrbit = { azimuth, elevation };
          const returned = orbitFromDirection(directionFromOrbit(orbit, world), world);
          expect(returned.azimuth).toBeCloseTo(azimuth, 9);
          expect(returned.elevation).toBeCloseTo(elevation, 9);
        }
      }
    }
  });

  it('should default to the glTF world and reproduce the documented fit direction', () => {
    const direction = directionFromOrbit({ azimuth: 45, elevation: 30 });
    expectVectorClose(direction, [0.612_372_435_7, 0.5, 0.612_372_435_7]);
    expectVectorClose(direction, directionFromOrbit({ azimuth: 45, elevation: 30 }, { unit: 'meter' }));
    expect(orbitFromDirection([0, 0, 1])).toEqual({ azimuth: 0, elevation: 0 });
    expect(orbitFromDirection([1, 0, 0]).azimuth).toBeCloseTo(90, 9);
  });

  it('should report azimuth zero at either pole', () => {
    for (const world of legalWorlds) {
      const up = axisVector(world.up);
      const down: RenderVector3 = [-up[0], -up[1], -up[2]];
      const above = orbitFromDirection(up, world);
      const below = orbitFromDirection(down, world);
      // Exactly zero, not a negative zero left behind by `atan2`.
      expect(above.azimuth).toBe(0);
      expect(below.azimuth).toBe(0);
      expect(above.elevation).toBeCloseTo(90, 9);
      expect(below.elevation).toBeCloseTo(-90, 9);
    }
  });

  it('should normalize azimuth into the half-open -180 to 180 range', () => {
    // Opposite `world.forward` is the boundary: it reports 180, never -180.
    expect(orbitFromDirection([0, 0, -1]).azimuth).toBeCloseTo(180, 9);
    expect(orbitFromDirection(directionFromOrbit({ azimuth: 405, elevation: 0 })).azimuth).toBeCloseTo(45, 9);
    expect(orbitFromDirection(directionFromOrbit({ azimuth: -270, elevation: 0 })).azimuth).toBeCloseTo(
      90,
      9,
    );
  });

  it('should ignore direction magnitude', () => {
    expect(orbitFromDirection([0, 8, 8]).elevation).toBeCloseTo(45, 9);
    expect(orbitFromDirection([0, 0.001, 0.001]).elevation).toBeCloseTo(45, 9);
  });

  it('should reject invalid orbits, directions, and worlds at their exact path', () => {
    const invalidOrbits: readonly (readonly [unknown, string])[] = [
      [null, 'orbit must be an object'],
      [[45, 30], 'orbit must be an object'],
      [{ azimuth: 0, elevation: 0, roll: 0 }, 'orbit contains unknown property "roll"'],
      [{ elevation: 0 }, 'orbit.azimuth must be a finite number'],
      [{ azimuth: Number.NaN, elevation: 0 }, 'orbit.azimuth must be a finite number'],
      [{ azimuth: 0 }, 'orbit.elevation must be a finite number'],
      [{ azimuth: 0, elevation: 90.1 }, 'orbit.elevation must be between -90 and 90'],
      [{ azimuth: 0, elevation: -90.1 }, 'orbit.elevation must be between -90 and 90'],
    ];
    for (const [orbit, message] of invalidOrbits) {
      expect(() => directionFromOrbit(orbit as RenderOrbit)).toThrow(TypeError);
      expect(() => directionFromOrbit(orbit as RenderOrbit)).toThrow(message);
    }

    const invalidDirections: readonly (readonly [unknown, string])[] = [
      [[0, 0, 0], 'direction must not be zero length'],
      [[0, 1], 'direction must contain three finite numbers'],
      ['up', 'direction must contain three finite numbers'],
      [[0, Number.NaN, 1], 'direction must contain three finite numbers'],
    ];
    for (const [direction, message] of invalidDirections) {
      expect(() => orbitFromDirection(direction as RenderVector3)).toThrow(message);
    }

    // Both helpers validate the world by the same rule the request does.
    for (const world of [{ up: '-x' }, { up: '+z', forward: '+z' }, { north: '+z' }] as const) {
      expect(() => directionFromOrbit({ azimuth: 0, elevation: 0 }, world as RenderWorld)).toThrow(TypeError);
      expect(() => orbitFromDirection([0, 0, 1], world as RenderWorld)).toThrow(TypeError);
    }
  });
});

describe('image filenames', () => {
  it('should derive singular and identified names', () => {
    expect(imageFileName('webp')).toBe('render.webp');
    expect(imageViewFileName('front', 'png')).toBe('render-front.png');
  });

  it('should name raw output by the same rule', () => {
    expect(imageFileName('raw')).toBe('render.raw');
    expect(imageViewFileName('frame', 'raw')).toBe('render-frame.raw');
  });
});
