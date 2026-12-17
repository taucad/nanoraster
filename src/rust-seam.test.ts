/**
 * Seam guard for the rules that exist twice: once in `src/options.ts` as the
 * caller-facing precheck, once in `rust/render-core` as the authority. Editing
 * one side and not the other is the defect class this file exists to catch, so
 * these assertions read the Rust source rather than restating its values.
 */

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

import { describe, expect, it } from 'vitest';
import type { RenderImageOptions } from '#options.js';
import {
  renderImplicitMaxBisections,
  renderImplicitMaxImages,
  renderImplicitMaxSteps,
} from '#render-source.js';
import {
  directionFromOrbit,
  renderImageBloomRadiusRange,
  renderImageMaxGradientStops,
  renderImageEmitterLightGainRange,
  renderImageMaxPositionalLights,
  renderImagePositionalLightIntensityRange,
  renderImageSpotAngleRange,
  renderImageBloomStrengthRange,
  renderImageEmitterThresholdRange,
  renderImageMaxSections,
  toImageRequestJson,
} from '#options.js';

const root = resolve(import.meta.dirname, '..');
const read = (path: string): string => readFileSync(resolve(root, path), 'utf8');
const renderCoreLib = read('rust/render-core/src/lib.rs');
const renderCoreOptions = read('rust/render-core/src/options.rs');
const optionsSource = read('src/options.ts');
const renderCoreImplicit = read('rust/render-core/src/implicit.rs');

const capture = (source: string, pattern: RegExp, what: string): string => {
  const match = pattern.exec(source);
  if (!match?.[1]) {
    throw new Error(`could not locate ${what}; re-pin this seam against the current source`);
  }
  return match[1];
};

/** The default fit orbit, read from render-core rather than restated. */
const defaultFitOrbit = {
  azimuth: Number(
    capture(
      renderCoreOptions,
      /const DEFAULT_FIT_AZIMUTH_DEG: f64 = ([\d.]+);/u,
      'DEFAULT_FIT_AZIMUTH_DEG in rust/render-core/src/options.rs',
    ),
  ),
  elevation: Number(
    capture(
      renderCoreOptions,
      /const DEFAULT_FIT_ELEVATION_DEG: f64 = ([\d.]+);/u,
      'DEFAULT_FIT_ELEVATION_DEG in rust/render-core/src/options.rs',
    ),
  ),
};

describe('TypeScript mirrors of render-core rules', () => {
  it('pins the implicit-surface limits to render-core', () => {
    const limit = (name: string): number =>
      Number(
        capture(
          renderCoreImplicit,
          new RegExp(`const ${name}: (?:u32|usize) = (\\d+);`, 'u'),
          `${name} in rust/render-core/src/implicit.rs`,
        ),
      );
    expect(renderImplicitMaxSteps).toBe(limit('MAX_STEPS'));
    expect(renderImplicitMaxImages).toBe(limit('MAX_IMAGES'));
    expect(renderImplicitMaxBisections).toBe(limit('MAX_BISECTIONS'));
  });

  it('pins the section-plane limit to render-core MAX_SECTION_PLANES', () => {
    const limit = capture(
      renderCoreLib,
      /pub const MAX_SECTION_PLANES: usize = (\d+);/u,
      'MAX_SECTION_PLANES in rust/render-core/src/lib.rs',
    );
    expect(renderImageMaxSections).toBe(Number(limit));
    expect(renderImageMaxSections).toBe(8);
  });

  it('pins the gradient stop limit to render-core', () => {
    expect(
      Number(capture(renderCoreLib, /pub const MAX_GRADIENT_STOPS: usize = (\d+);/u, 'MAX_GRADIENT_STOPS')),
    ).toBe(renderImageMaxGradientStops);
  });

  it('pins the light-source and bloom ranges and defaults to render-core', () => {
    const range = (name: string): readonly number[] =>
      capture(
        renderCoreOptions,
        new RegExp(`const ${name}: std::ops::RangeInclusive<f32> = ([^;]+);`, 'u'),
        name,
      )
        .split('..=')
        .map(Number);
    expect(range('EMITTER_THRESHOLD_RANGE')).toEqual([...renderImageEmitterThresholdRange]);
    expect(range('BLOOM_STRENGTH_RANGE')).toEqual([...renderImageBloomStrengthRange]);
    expect(range('BLOOM_RADIUS_RANGE')).toEqual([...renderImageBloomRadiusRange]);
    expect(range('EMITTER_LIGHT_GAIN_RANGE')).toEqual([...renderImageEmitterLightGainRange]);
    expect(range('PATCH_DIRECTIONALITY_RANGE')).toEqual([0, 1]);
    expect(range('POSITIONAL_INTENSITY_RANGE')).toEqual([...renderImagePositionalLightIntensityRange]);
    expect(range('SPOT_ANGLE_RANGE')).toEqual([...renderImageSpotAngleRange]);
    expect(range('SPOT_PENUMBRA_RANGE')).toEqual([0, 1]);
    expect(
      Number(capture(renderCoreLib, /pub const MAX_POSITIONAL_LIGHTS: usize = (\d+);/u, 'positional lights')),
    ).toBe(renderImageMaxPositionalLights);
    const emitterLights = capture(
      renderCoreLib,
      /impl Default for EmitterLights \{[^}]*Self \{([^}]*)\}/u,
      'EmitterLights::default',
    );
    expect(emitterLights.replaceAll(/\s+/gu, ' ').trim()).toBe(
      'gain: 30.0, max_lights: 4, patch_directionality: 0.35,',
    );
    expect(optionsSource).toContain('`renderImageEmitterLightGainRange`. @default 30 */');
    expect(optionsSource).toContain('`renderImageMaxPositionalLights`. @default 4 */');
    expect(optionsSource).toContain('from 0 to 1. @default 0.35 */');
    expect(capture(renderCoreOptions, /const DEFAULT_SPOT_ANGLE: f32 = ([\d.]+);/u, 'spot angle')).toBe(
      '60.0',
    );
    expect(optionsSource).toContain('`renderImageSpotAngleRange`. @default 60 */');
    const threshold = capture(
      renderCoreLib,
      /pub const DEFAULT_EMITTER_THRESHOLD: f32 = ([\d.]+);/u,
      'threshold',
    );
    expect(optionsSource).toContain(`@default ${threshold} */`);
    const bloom = capture(renderCoreLib, /impl Default for Bloom \{[^}]*Self \{([^}]*)\}/u, 'Bloom::default');
    expect(bloom.replaceAll(/\s+/gu, ' ').trim()).toBe('strength: 0.8, radius: 0.4,');
    expect(optionsSource).toContain('`BloomNode` strength, from 0 to 3. @default 0.8 */');
    expect(optionsSource).toContain('the widest. @default 0.4 */');
  });

  it('pins the ground defaults and bounds to render-core', () => {
    const defaults = (name: string): string =>
      capture(renderCoreLib, new RegExp(`impl Default for ${name} \\{[^}]*Self \\{([^}]*)\\}`, 'u'), name)
        .replaceAll(/\s+/gu, ' ')
        .trim();
    expect(defaults('GroundShadow')).toBe('opacity: 0.9, gamma: 0.75,');
    expect(defaults('GroundOcclusion')).toBe('strength: 0.3, falloff: 0.05, upward: 0.45,');
    expect(defaults('GroundPool')).toBe('exposure: 0.25, strength: 0.35, extent: 1.2,');
    expect(defaults('GroundLight')).toContain('opacity: 0.12, falloff: 1.8, min_falloff: 0.3, extent: 3.3,');
    expect(defaults('GroundLight')).toContain('[230.0 / 255.0, 234.0 / 255.0, 245.0 / 255.0, 1.0]');
    const ground = capture(
      renderCoreOptions,
      /(fn validate_ground[\s\S]*?for \(name, value, range\))/u,
      'ground',
    );
    expect(ground).toContain('const UNIT: std::ops::RangeInclusive<f32> = 0.0..=1.0;');
    expect(ground).toContain('("ground.grounded", ground.grounded, UNIT)');
    for (const [name, [low, high]] of [
      ['ground.floating', [0, 10]],
      ['ground.horizonFade', [0.1, 90]],
      ['ground.shadow.gamma', [0.1, 10]],
      ['ground.light.falloff', [0.01, 100]],
      ['ground.light.minFalloff', [0, 10]],
      ['ground.light.extent', [0, 10]],
      ['ground.occlusion.falloff', [0.001, 10]],
      ['ground.pool.exposure', [0, 100]],
      ['ground.pool.strength', [0, 4]],
      ['ground.pool.extent', [0.01, 10]],
    ] as const) {
      expect(ground).toMatch(
        new RegExp(
          `"${name.replaceAll('.', '\\.')}", [^,]+, ${String(low)}(\\.0)?\\.\\.=${String(high)}(\\.0)?\\)`,
          'u',
        ),
      );
    }
  });

  it('emits render-core world messages verbatim for the same inputs', () => {
    const messages = [...renderCoreOptions.matchAll(/"(world\.up and world\.forward must [^"]+)"/gu)].map(
      (match) => match[1],
    );
    expect(messages).toEqual([
      'world.up and world.forward must be provided together',
      'world.up and world.forward must name different axes',
    ]);
    const [together, different] = messages;
    const reject =
      (world: unknown): (() => string) =>
      () =>
        toImageRequestJson({ format: 'png', world } as RenderImageOptions);
    expect(reject({ up: '-x' })).toThrow(together);
    expect(reject({ forward: '-x' })).toThrow(together);
    expect(reject({ up: '+z', forward: '-z' })).toThrow(different);
    // Neither rule bans a left-handed-looking pair: render-core has none.
    expect(reject({ up: '+z', forward: '+y' })).not.toThrow();
  });

  it('leaves a degenerate camera up to render-core, which substitutes an axis', () => {
    // render-core resolves an `up` collinear with the view against the
    // declared world instead of refusing it, so no camera rule here may reject
    // the pair. The substitution itself is render-core's alone: this seam pins
    // that the rejection is absent and that the two fallback axes are the
    // declared world's own.
    expect(renderCoreOptions).not.toContain('and up must not be collinear');
    expect(
      capture(
        renderCoreOptions,
        /let forward = (world\.direction\(world\.caller_forward\));/u,
        'the first screen-up fallback in rust/render-core/src/options.rs',
      ),
    ).toBe('world.direction(world.caller_forward)');
    const world = { up: '+z', forward: '-y' } as const;
    const fit =
      (camera: unknown): (() => string) =>
      () =>
        toImageRequestJson({ format: 'png', world, camera } as RenderImageOptions);
    // Along the declared up, along the declared forward, and a contradictory
    // explicit pair: every one of them is render-core's to resolve.
    expect(fit({ framing: 'fit', direction: [0, 0, 1] })).not.toThrow();
    expect(fit({ framing: 'fit', direction: [0, -1, 0], up: [0, -2, 0] })).not.toThrow();
    expect(fit({ framing: 'fit', up: directionFromOrbit(defaultFitOrbit, world) })).not.toThrow();
  });

  it('derives the documented fit-direction default from render-core orbit angles', () => {
    // Both sides build the default fit direction from an orbit rather than a
    // literal, so the seam is the pair of angles plus the documented result.
    expect(defaultFitOrbit).toEqual({ azimuth: 45, elevation: 30 });
    const documented = capture(
      optionsSource,
      /Direction from the subject[^*]*@default \[([^\]]+)\]/u,
      'the fit-direction @default tag in src/options.ts',
    )
      .split(',')
      .map(Number);
    expect(documented).toHaveLength(3);
    for (const [index, component] of directionFromOrbit(defaultFitOrbit).entries()) {
      expect(documented[index]).toBeCloseTo(component, 9);
    }
  });
});
