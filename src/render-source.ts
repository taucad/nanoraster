/** What a render call draws: a binary glTF, or one implicit surface. */

import { RenderError } from '#render-error.js';
import type { RenderVector3 } from '#options.js';

/** Largest `maxSteps` an implicit surface may ask for. @public */
export const renderImplicitMaxSteps = 1024;

/** Most images one implicit surface may carry. @public */
export const renderImplicitMaxImages = 4;

/** Largest `march.bisections` an implicit surface may ask for. @public */
export const renderImplicitMaxBisections = 24;

/**
 * Texel format of an implicit-surface image. Every one filters on every
 * WebGPU device; the source reads it as `f32` channels.
 *
 * @public
 */
export type RenderImplicitImageFormat =
  | 'r8unorm'
  | 'rgba8unorm'
  | 'rgba8unorm-srgb'
  | 'r16float'
  | 'rgba16float';

/** Fields every implicit-surface image has, whatever its dimension. */
type RenderImplicitImageBase = {
  /** Texel format. */
  readonly format: RenderImplicitImageFormat;
  /**
   * The texels, tightly packed: x fastest, then y, then z, each texel in the
   * format's own bytes (`r16float` and `rgba16float` little-endian halves).
   * The length is the product of `size` times the format's bytes per texel.
   */
  readonly texels: Uint8Array;
  /** Filter between texels. @default 'linear' */
  readonly filter?: 'nearest' | 'linear';
  /** What a coordinate outside 0 to 1 reads, on every axis. @default 'clamp' */
  readonly address?: 'clamp' | 'repeat' | 'mirror';
};

/**
 * An image an implicit surface's WGSL reads. Image `i` of the list is bound
 * as `nr_image_2d_<i>: texture_2d<f32>` or `nr_image_3d_<i>: texture_3d<f32>`,
 * with its filter and address mode in `nr_image_sampler_<i>: sampler`; every
 * unused slot holds a 1 x 1 placeholder. Read it with `textureSampleLevel` or
 * `textureLoad`: `textureSample` is not allowed inside the march's loop.
 * One mip level; a side is at most 4,096 texels in 2D and 256 in 3D, and the
 * texels of one surface at most 64 MiB.
 *
 * @public
 */
export type RenderImplicitImage =
  | (RenderImplicitImageBase & {
      readonly dimension: '2d';
      /** Width and height in texels. */
      readonly size: readonly [width: number, height: number];
    })
  | (RenderImplicitImageBase & {
      readonly dimension: '3d';
      /** Width, height and depth in texels. */
      readonly size: readonly [width: number, height: number, depth: number];
    });

/**
 * How the sphere trace of an implicit surface resolves what a plain march
 * gets wrong: a step that lands past the surface, a ray that runs out of
 * steps, the step length, and the normal at a hit. Every member is optional,
 * and an omitted `march` takes every default.
 *
 * @public
 */
export type RenderImplicitMarch = {
  /**
   * Halvings of the bracket a step leaves behind when it lands past the
   * surface, from 0 to {@link renderImplicitMaxBisections}. A distance that
   * overestimates (an approximate ellipsoid, a subtracted shape) carries a
   * step into a thin wall; the bisection puts the hit back on the surface,
   * in the colour pass and the ambient-occlusion pass alike. Only a ray that
   * crosses pays for it. 0 takes the sample past the surface as the hit.
   *
   * @default 12
   */
  readonly bisections?: number;
  /**
   * What a ray that runs out of `maxSteps` draws. `'background'` draws
   * nothing there. `'surface'` samples the rest of the ray 24 times, bisects
   * the first sign change it finds and otherwise takes the march's closest
   * approach to the surface, and draws the surface there: a ray that ran out
   * has proved only that nothing lies behind its last step.
   *
   * @default 'background'
   */
  readonly unresolved?: 'background' | 'surface';
  /**
   * Over-relaxation: each step goes this many safe radii, at least 1 and
   * below 2, while the safe spheres at its two ends overlap. Where they do
   * not, the march returns to the safe step and relaxes no more. A rejected
   * relaxed step still spends one of `maxSteps`, so a tight step cap can need
   * raising to keep every hit of a distance that never overestimates. Keep 1,
   * which never relaxes, for a distance that overestimates: a longer step can
   * jump a thin wall whole.
   *
   * @default 1
   */
  readonly relaxation?: number;
  /** Offset of the four normal taps around a hit, in the surface's units. @default twice `hitDistance` */
  readonly normalOffset?: number;
  /**
   * The source defines `fn gradient(p: vec3f) -> vec4f`: the outward
   * gradient of `sdf` in `xyz`, and `w` above 0.5 where it is valid. A hit's
   * normal is that gradient where it is valid and non-zero, and the four taps
   * elsewhere. A source without the function fails with the `parse` code.
   *
   * @default false
   */
  readonly gradient?: boolean;
};

/**
 * A surface defined by a signed-distance function written in WGSL. NanoRaster
 * sphere-traces it inside `bounds` and then lights, occludes, tone-maps and
 * encodes it exactly as it does a glTF surface, with the same lighting text.
 * A section plane that clips surfaces opens it and draws a cap in the
 * surface's colour at the cut.
 *
 * @public
 */
export type RenderImplicitSurface = {
  /**
   * WGSL declarations. Must define `fn sdf(p: vec3f) -> f32`, the signed
   * distance from `p` to the surface (negative inside) in the surface's own
   * units. May define `fn material(p: vec3f)` returning a struct with the
   * members `color: vec3f` (linear RGB), `roughness: f32` and
   * `metallic: f32`, which then colours every point and every section cap.
   * Declares no entry point, no resource binding and no name that starts
   * with `nr_`; it may read NanoRaster's `nr_image_*` names (see
   * {@link RenderImplicitImage}). The text is compiled unmodified, and a
   * source that does not compile fails with the `shader` code before any
   * frame is drawn.
   */
  readonly wgsl: string;
  /** Axis-aligned box, in the surface's own space, that contains the surface. Rays march inside it only. */
  readonly bounds: { readonly min: RenderVector3; readonly max: RenderVector3 };
  /**
   * Column-major 4x4 matrix placing the surface's space in the glTF scene
   * (right-handed, +Y up, metres), as a glTF node `matrix` does.
   *
   * @default identity
   */
  readonly transform?: readonly number[];
  /**
   * Values for the source's module-scope `override` declarations, by name.
   * A new set of values compiles a pipeline; everything else here does not.
   */
  readonly parameters?: Readonly<Record<string, number>>;
  /**
   * One material for a source that defines no `material` function. A source
   * that defines one always shades with it, and this is ignored.
   *
   * @default `{ color: [0.8, 0.8, 0.8], roughness: 0.5, metallic: 0 }`
   */
  readonly material?: {
    readonly color?: RenderVector3;
    readonly roughness?: number;
    readonly metallic?: number;
  };
  /**
   * Most steps of one march along a ray, from 1 to 1024, one `sdf` evaluation
   * each. A crossing's bisections, an unresolved ray's search (see
   * {@link RenderImplicitMarch}) and a hit's four normal taps come on top.
   *
   * @default 256
   */
  readonly maxSteps?: number;
  /**
   * Fraction of the returned distance each step advances, above 0 and at most
   * 1. Lower it for a function that overestimates distance.
   *
   * @default 1
   */
  readonly stepScale?: number;
  /** A ray stops where `sdf` falls below this, in the surface's units. @default 1e-4 of the bounds diagonal */
  readonly hitDistance?: number;
  /** Crossings, unresolved rays, relaxation and normals of the march. @default every member's default */
  readonly march?: RenderImplicitMarch;
  /** Images the source reads, at most {@link renderImplicitMaxImages}. @default [] */
  readonly images?: readonly RenderImplicitImage[];
};

/**
 * The input of a render call: GLB bytes with owned `ArrayBuffer` storage, or
 * one implicit surface.
 *
 * @public
 */
export type RenderSource = Uint8Array<ArrayBuffer> | { readonly implicit: RenderImplicitSurface };

const implicitKeys = new Set([
  'wgsl',
  'bounds',
  'transform',
  'parameters',
  'material',
  'maxSteps',
  'stepScale',
  'hitDistance',
  'march',
  'images',
]);

const imageKeys = new Set(['dimension', 'format', 'size', 'texels', 'filter', 'address']);

const bytesPerTexel: ReadonlyMap<unknown, number> = new Map([
  ['r8unorm', 1],
  ['r16float', 2],
  ['rgba8unorm', 4],
  ['rgba8unorm-srgb', 4],
  ['rgba16float', 8],
]);

/**
 * The image list without its texels, which travel after the JSON, and those
 * texels in list order. Range checks stay in render-core.
 */
const splitImages = (images: unknown): { readonly described: unknown[]; readonly texels: Uint8Array[] } => {
  if (!Array.isArray(images)) {
    throw new TypeError('implicit.images must be an array');
  }
  const entries: readonly unknown[] = images;
  const described: unknown[] = [];
  const texels: Uint8Array[] = [];
  for (const [index, image] of entries.entries()) {
    if (typeof image !== 'object' || image === null) {
      throw new TypeError(`implicit.images[${index}] must be an object`);
    }
    const unknownKey = Object.keys(image).find((key) => !imageKeys.has(key));
    if (unknownKey !== undefined) {
      throw new TypeError(
        `implicit.images[${index}] contains unknown property ${JSON.stringify(unknownKey)}`,
      );
    }
    const { texels: bytes, ...rest } = image as Record<string, unknown>;
    if (!(bytes instanceof Uint8Array)) {
      throw new TypeError(`implicit.images[${index}].texels must be a Uint8Array`);
    }
    // Concatenation erases where one image's texels end, so each length is
    // checked here; a format or size render-core would refuse is left to it.
    const { format, size } = rest;
    const texelBytes = bytesPerTexel.get(format);
    if (texelBytes !== undefined && Array.isArray(size) && size.every((side) => Number.isInteger(side))) {
      const length = (size as number[]).reduce((product, side) => product * side, texelBytes);
      if (bytes.byteLength !== length) {
        throw new TypeError(`implicit.images[${index}].texels must hold ${length} bytes`);
      }
    }
    described.push(rest);
    texels.push(bytes);
  }
  return { described, texels };
};

/**
 * The bytes a binding renders from: the GLB itself, or the implicit surface
 * as the JSON render-core parses, then a NUL and the images' texels in list
 * order (JSON never holds a raw NUL). Range checks stay in render-core, which
 * owns them for both artifacts; this rejects only what JSON would mangle.
 *
 * @internal
 * @param source - GLB bytes or an implicit surface
 * @returns The bytes for the binding's source argument
 */
export const sourceBytes = (source: RenderSource): Uint8Array<ArrayBuffer> => {
  if (source instanceof Uint8Array) {
    return source;
  }
  try {
    const input: unknown = source;
    if (typeof input !== 'object' || input === null || !('implicit' in input)) {
      throw new TypeError('source must be GLB bytes or { implicit }');
    }
    const implicit: unknown = source.implicit;
    if (
      typeof implicit !== 'object' ||
      implicit === null ||
      !('wgsl' in implicit) ||
      typeof implicit.wgsl !== 'string'
    ) {
      throw new TypeError('implicit.wgsl must be a string');
    }
    const unknownKey = Object.keys(implicit).find((key) => !implicitKeys.has(key));
    if (unknownKey !== undefined) {
      throw new TypeError(`implicit contains unknown property ${JSON.stringify(unknownKey)}`);
    }
    const images = 'images' in implicit ? implicit.images : undefined;
    const { described, texels } = splitImages(images === undefined ? [] : images);
    const json = new TextEncoder().encode(
      JSON.stringify({ implicit: { ...implicit, images: described } }, (_key, value: unknown) => {
        if (typeof value === 'number' && !Number.isFinite(value)) {
          throw new TypeError('implicit values must be finite numbers');
        }
        return value;
      }),
    );
    if (texels.length === 0) {
      return json;
    }
    const length = texels.reduce((total, bytes) => total + bytes.byteLength, json.byteLength + 1);
    const bytes = new Uint8Array(length);
    bytes.set(json);
    let offset = json.byteLength + 1;
    for (const image of texels) {
      bytes.set(image, offset);
      offset += image.byteLength;
    }
    return bytes;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new RenderError('parse', `parse: ${message}`);
  }
};
