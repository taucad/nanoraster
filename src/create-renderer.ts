/** Persistent renderer façade: one GPU device reused across calls. */

import type { RenderedImageFile } from '#image-file.js';
import { RenderError } from '#render-error.js';
import type { RenderSource } from '#render-source.js';
import { sourceBytes } from '#render-source.js';
import type {
  RenderImageOptions,
  RenderImagesOptions,
  RenderedImagesResult,
  StrictRenderImagesOptions,
} from '#options.js';
import { serializeImageOptions, toRenderedImageFile } from '#render-image.js';
import { assembleRenderedImages, serializeImagesOptions } from '#render-images.js';
import type { RawRendererHandle } from '#renderer.js';
import { createRendererRaw } from '#renderer.js';

/**
 * Options accepted by {@link createRenderer} and {@link describeAdapter}.
 *
 * @public
 */
export type CreateRendererOptions = {
  /**
   * GPU selection hint. On dual-GPU machines `'high-performance'` prefers the
   * discrete GPU; small, frequent renders should prefer `'low-power'`.
   * Pixel output is identical either way on a given adapter.
   *
   * @default 'high-performance'
   */
  readonly powerPreference?: 'high-performance' | 'low-power';
};

/**
 * A persistent GPU renderer: one adapter, device, shader, and pipeline set
 * reused across calls, with a lifetime and a power preference you choose (the
 * one-shot functions share a renderer of their own that has neither). Pixels
 * are byte-identical to the one-shot functions on the same adapter. A renderer
 * is single-realm — create it inside the worker that uses it (handles cannot
 * cross `postMessage`; bytes can) — and calls on one renderer run in sequence.
 *
 * @public
 */
export type Renderer = {
  /** Render one view to one owned `render.<format>` image on the warm device. */
  readonly renderImage: (source: RenderSource, options: RenderImageOptions) => Promise<RenderedImageFile>;
  /** Render an ordered plan of identified views (with per-view output overrides) in one call. */
  readonly renderImages: <const Options extends RenderImagesOptions>(
    source: RenderSource,
    options: StrictRenderImagesOptions<Options>,
  ) => Promise<RenderedImagesResult<Options>>;
  /**
   * Destroy the GPU device once in-flight calls settle. Later calls reject
   * with a {@link RenderError} whose code is `'gpu'` — recreate the renderer
   * rather than retrying the call.
   */
  readonly dispose: () => void;
  /** `using renderer = await createRenderer()` disposes at scope exit. */
  readonly [Symbol.dispose]: () => void;
};

const createRendererKeys = new Set(['powerPreference']);

/** Validate creation options and render them as the wire request. @internal */
export const serializeCreateOptions = (options: CreateRendererOptions | undefined): string | undefined => {
  if (options === undefined) {
    return undefined;
  }
  try {
    const input: unknown = options;
    if (typeof input !== 'object' || input === null || Array.isArray(input)) {
      throw new TypeError('options must be an object');
    }
    const unknownKey = Object.keys(input).find((key) => !createRendererKeys.has(key));
    if (unknownKey !== undefined) {
      throw new TypeError(`options contains unknown property ${JSON.stringify(unknownKey)}`);
    }
    const { powerPreference } = options;
    if (
      powerPreference !== undefined &&
      !['high-performance', 'low-power'].some((preference) => preference === powerPreference)
    ) {
      throw new TypeError('powerPreference must be high-performance or low-power');
    }
    return powerPreference === undefined ? undefined : JSON.stringify({ powerPreference });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new RenderError('parse', `parse: ${message}`);
  }
};

/**
 * Create a renderer that keeps the GPU device, shader, and pipelines alive
 * across calls. Dispose it deliberately (`dispose()` or `using`) when the
 * worker or process is done rendering.
 *
 * @public
 * @param options - GPU selection hints
 * @returns The persistent renderer
 */
export const createRenderer = async (options?: CreateRendererOptions): Promise<Renderer> => {
  const optionsJson = serializeCreateOptions(options);
  let handle: RawRendererHandle;
  try {
    handle = await createRendererRaw(optionsJson);
  } catch (error) {
    throw RenderError.from(error);
  }

  let disposed = false;
  // Calls on one renderer run in sequence: the chain keeps ordering while the
  // catch keeps one failed render from wedging every later call.
  let queue: Promise<unknown> = Promise.resolve();
  const enqueue = <Value>(job: () => Promise<Value>): Promise<Value> => {
    const next = queue.then(() => {
      if (disposed) {
        throw new RenderError('gpu', 'gpu: renderer disposed');
      }
      return job();
    });
    queue = next.catch(() => undefined);
    return next;
  };
  const dispose = (): void => {
    if (disposed) {
      return;
    }
    disposed = true;
    void queue.then(() => {
      handle.dispose();
    });
  };

  return {
    // Validation happens before the enqueue, not inside it: a parse failure is
    // the caller's own and is answered immediately, exactly as the one-shot
    // functions answer it, rather than waiting behind a render in flight.
    renderImage: async (source, renderOptions) => {
      const request = serializeImageOptions(renderOptions);
      const glb = sourceBytes(source);
      return enqueue(async () => {
        let bytes: Uint8Array<ArrayBuffer>;
        try {
          bytes = await handle.renderImage(glb, request);
        } catch (error) {
          throw RenderError.from(error);
        }
        return toRenderedImageFile(renderOptions, bytes);
      });
    },
    renderImages: async (source, renderOptions) => {
      const request = serializeImagesOptions(renderOptions);
      const glb = sourceBytes(source);
      return enqueue(async () => {
        try {
          return assembleRenderedImages(renderOptions, await handle.renderImages(glb, request));
        } catch (error) {
          throw RenderError.from(error);
        }
      });
    },
    dispose,
    [Symbol.dispose]: dispose,
  };
};
