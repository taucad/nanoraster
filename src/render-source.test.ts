import { describe, expect, it } from 'vitest';
import { RenderError } from '#render-error.js';
import type { RenderImplicitSurface, RenderSource } from '#render-source.js';
import {
  renderImplicitMaxBisections,
  renderImplicitMaxImages,
  renderImplicitMaxSteps,
  sourceBytes,
} from '#render-source.js';

const bounds = { min: [-1, -1, -1], max: [1, 1, 1] } as const;
const wgsl = 'fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }';
const decoder = new TextDecoder();

const split = (bytes: Uint8Array): { json: unknown; texels: Uint8Array } => {
  const boundary = bytes.indexOf(0);
  const end = boundary === -1 ? bytes.length : boundary;
  return {
    json: JSON.parse(decoder.decode(bytes.subarray(0, end))),
    texels: boundary === -1 ? new Uint8Array() : bytes.subarray(boundary + 1),
  };
};

const failure = (source: unknown): RenderError => {
  try {
    sourceBytes(source as RenderSource);
  } catch (error) {
    return error as RenderError;
  }
  throw new Error('expected sourceBytes to throw');
};

describe('sourceBytes', () => {
  it('should pass GLB bytes through untouched', () => {
    const glb = new Uint8Array([0x67, 0x6c, 0x54, 0x46]);
    expect(sourceBytes(glb)).toBe(glb);
  });

  it('should send an implicit surface as JSON with no texel tail', () => {
    const implicit: RenderImplicitSurface = { wgsl, bounds, parameters: { radius: 0.5 }, maxSteps: 64 };
    const bytes = sourceBytes({ implicit });
    expect(bytes.includes(0)).toBe(false);
    expect(split(bytes).json).toEqual({ implicit: { ...implicit, images: [] } });
  });

  it('should send the march options as they are, range checks left to render-core', () => {
    const march = {
      bisections: 0,
      unresolved: 'surface',
      relaxation: 1.5,
      normalOffset: 0.01,
      gradient: true,
    } as const;
    expect(split(sourceBytes({ implicit: { wgsl, bounds, march } })).json).toEqual({
      implicit: { wgsl, bounds, march, images: [] },
    });
    const unchecked = { wgsl, bounds, march: { bisections: 99, steps: 1 } };
    expect(split(sourceBytes({ implicit: unchecked })).json).toEqual({
      implicit: { ...unchecked, images: [] },
    });
  });

  it('should treat undefined images as none', () => {
    const bytes = sourceBytes({ implicit: { wgsl, bounds, images: undefined } });
    expect(split(bytes).json).toEqual({ implicit: { wgsl, bounds, images: [] } });
  });

  it('should leave a format or size render-core refuses to render-core', () => {
    const texels = new Uint8Array(3);
    for (const image of [
      { dimension: '2d', format: 'bgra8unorm', size: [1, 1], texels },
      { dimension: '2d', format: 'constructor', size: [1, 1], texels },
      { dimension: '2d', format: 'r8unorm', size: 1, texels },
      { dimension: '2d', format: 'r8unorm', size: [1.5, 2], texels },
    ]) {
      const bytes = sourceBytes({ implicit: { wgsl, bounds, images: [image] } } as never);
      expect(split(bytes).texels).toEqual(texels);
    }
  });

  it('should move image texels after a NUL, in list order', () => {
    const bytes = sourceBytes({
      implicit: {
        wgsl,
        bounds,
        images: [
          { dimension: '2d', format: 'rgba8unorm', size: [1, 1], texels: new Uint8Array([1, 2, 3, 4]) },
          {
            dimension: '3d',
            format: 'r8unorm',
            size: [1, 1, 2],
            texels: new Uint8Array([5, 6]),
            filter: 'nearest',
          },
        ],
      },
    });
    const { json, texels } = split(bytes);
    expect(json).toEqual({
      implicit: {
        wgsl,
        bounds,
        images: [
          { dimension: '2d', format: 'rgba8unorm', size: [1, 1] },
          { dimension: '3d', format: 'r8unorm', size: [1, 1, 2], filter: 'nearest' },
        ],
      },
    });
    expect([...texels]).toEqual([1, 2, 3, 4, 5, 6]);
  });

  it('should refuse what JSON would mangle as a parse failure', () => {
    const cases: Array<[unknown, string]> = [
      [null, 'GLB bytes or { implicit }'],
      [{ glb: true }, 'GLB bytes or { implicit }'],
      [{ implicit: null }, 'implicit.wgsl must be a string'],
      [{ implicit: { bounds } }, 'implicit.wgsl must be a string'],
      [{ implicit: { wgsl, bounds, sources: [] } }, 'unknown property "sources"'],
      [{ implicit: { wgsl, bounds, stepScale: Number.NaN } }, 'finite numbers'],
      [{ implicit: { wgsl, bounds, march: { relaxation: Number.POSITIVE_INFINITY } } }, 'finite numbers'],
      [{ implicit: { wgsl, bounds, images: {} } }, 'implicit.images must be an array'],
      [{ implicit: { wgsl, bounds, images: [null] } }, 'implicit.images[0] must be an object'],
      [
        {
          implicit: {
            wgsl,
            bounds,
            images: [{ dimension: '2d', size: [1, 1], texels: [1], format: 'r8unorm' }],
          },
        },
        'implicit.images[0].texels must be a Uint8Array',
      ],
      [
        { implicit: { wgsl, bounds, images: [{ dimension: '2d', url: 'x', texels: new Uint8Array(1) }] } },
        'implicit.images[0] contains unknown property "url"',
      ],
      [{ implicit: { wgsl, bounds, images: null } }, 'implicit.images must be an array'],
      [
        {
          implicit: {
            wgsl,
            bounds,
            images: [
              { dimension: '2d', format: 'r8unorm', size: [1, 1], texels: new Uint8Array([10, 20]) },
              { dimension: '2d', format: 'r8unorm', size: [1, 1], texels: new Uint8Array() },
            ],
          },
        },
        'implicit.images[0].texels must hold 1 bytes',
      ],
    ];
    for (const [source, message] of cases) {
      const error = failure(source);
      expect(error).toBeInstanceOf(RenderError);
      expect(error.code).toBe('parse');
      expect(error.message).toContain(message);
    }
  });

  it('should report a non-Error throw from a getter verbatim', () => {
    const implicit = {
      wgsl,
      bounds,
      get maxSteps(): number {
        throw 'getter failed';
      },
    };
    const error = failure({ implicit });
    expect(error.message).toBe('parse: getter failed');
  });

  it('should publish the input limits', () => {
    expect(renderImplicitMaxSteps).toBe(1024);
    expect(renderImplicitMaxImages).toBe(4);
    expect(renderImplicitMaxBisections).toBe(24);
  });
});
