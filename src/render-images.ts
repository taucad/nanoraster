/** Render one GLB to an ordered tuple of owned image files. */

import { createRenderedImageFile } from '#image-file.js';
import { RenderError } from '#render-error.js';
import type { RenderSource } from '#render-source.js';
import { sourceBytes } from '#render-source.js';
import type {
  RenderImageView,
  RenderImagesOptions,
  RenderTimings,
  RenderedImagesResult,
  StrictRenderImagesOptions,
} from '#options.js';
import { imageViewFileName, toImagesRequestJson } from '#options.js';
import type { RawImagesResult } from '#renderer.js';
import { renderManyRaw } from '#renderer.js';

/**
 * Validate and serialize plural options, wrapping validation failures in the
 * `parse` taxonomy.
 *
 * @internal
 * @param options - Shared settings and ordered views
 * @returns The validated JSON request
 */
export const serializeImagesOptions = (options: RenderImagesOptions): string => {
  try {
    return toImagesRequestJson(options);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new RenderError('parse', `parse: ${message}`);
  }
};

const parseTimings = (json: string): RenderTimings => {
  const object = (value: unknown, name: string): Record<string, unknown> => {
    if (value === null || typeof value !== 'object' || Array.isArray(value)) {
      throw new TypeError(`renderer contract violation: ${name} must be an object`);
    }
    return value as Record<string, unknown>;
  };
  const number = (value: unknown, name: string): number => {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new TypeError(`renderer contract violation: ${name} must be a finite number`);
    }
    return value;
  };

  const boolean = (value: unknown, name: string): boolean => {
    if (typeof value !== 'boolean') {
      throw new TypeError(`renderer contract violation: ${name} must be a boolean`);
    }
    return value;
  };

  const raw = object(JSON.parse(json), 'timings');
  for (const key of ['views', 'sections']) {
    if (!Array.isArray(raw[key])) {
      throw new TypeError(`renderer contract violation: timings.${key} must be an array`);
    }
  }
  return {
    parse: number(raw['parse'], 'timings.parse'),
    setup: number(raw['setup'], 'timings.setup'),
    capBuild: number(raw['capBuild'], 'timings.capBuild'),
    upload: number(raw['upload'], 'timings.upload'),
    peakReadbackBytes: number(raw['peakReadbackBytes'], 'timings.peakReadbackBytes'),
    glbParses: number(raw['glbParses'], 'timings.glbParses'),
    adapterDeviceRequests: number(raw['adapterDeviceRequests'], 'timings.adapterDeviceRequests'),
    pipelineSets: number(raw['pipelineSets'], 'timings.pipelineSets'),
    presentationBuilds: number(raw['presentationBuilds'], 'timings.presentationBuilds'),
    sceneUploads: number(raw['sceneUploads'], 'timings.sceneUploads'),
    targetAllocations: number(raw['targetAllocations'], 'timings.targetAllocations'),
    views: (raw['views'] as unknown[]).map((value, index) => {
      const view = object(value, `timings.views[${index}]`);
      if (typeof view['id'] !== 'string') {
        throw new TypeError(`renderer contract violation: timings.views[${index}].id must be a string`);
      }
      return {
        id: view['id'],
        render: number(view['render'], `timings.views[${index}].render`),
        overlay: number(view['overlay'], `timings.views[${index}].overlay`),
        encode: number(view['encode'], `timings.views[${index}].encode`),
      };
    }),
    sections: (raw['sections'] as unknown[]).map((value, index) => {
      const name = `timings.sections[${index}]`;
      const section = object(value, name);
      return {
        plane: number(section['plane'], `${name}.plane`),
        nodeIndex: number(section['nodeIndex'], `${name}.nodeIndex`),
        meshIndex: number(section['meshIndex'], `${name}.meshIndex`),
        primitiveIndex: number(section['primitiveIndex'], `${name}.primitiveIndex`),
        certified: boolean(section['certified'], `${name}.certified`),
        closedLoops: number(section['closedLoops'], `${name}.closedLoops`),
        openChains: number(section['openChains'], `${name}.openChains`),
      };
    }),
  };
};

/**
 * Map a raw binding result onto the typed, named result tuple (with the
 * parsed timings attached when the call requested them).
 *
 * @internal
 * @param options - The validated options the raw result answers
 * @param raw - Binding-level images plus optional timings JSON
 * @returns The ordered result tuple
 */
export const assembleRenderedImages = <const Options extends RenderImagesOptions>(
  options: StrictRenderImagesOptions<Options>,
  raw: RawImagesResult,
): RenderedImagesResult<Options> => {
  if (raw.images.length !== options.views.length) {
    throw new RenderError(
      'unknown',
      `renderer contract violation: expected ${options.views.length} images, received ${raw.images.length}`,
    );
  }
  const images = (options.views as readonly RenderImageView[]).map((view, index) => {
    const format = view.format ?? options.format;
    return {
      id: view.id,
      file: createRenderedImageFile({
        format,
        name: imageViewFileName(view.id, format),
        // eslint-disable-next-line @typescript-eslint/no-non-null-assertion -- Output cardinality is checked above.
        bytes: raw.images[index]!,
        width: view.width ?? options.width,
        height: view.height ?? options.height,
      }),
    };
  });
  const result =
    raw.timings === undefined ? images : Object.assign(images, { timings: parseTimings(raw.timings) });
  return result as RenderedImagesResult<Options>;
};

/**
 * Render ordered identified camera views while parsing and uploading the GLB
 * once. Each view may override the shared output settings (width, height,
 * format, quality), so a resolution or format ladder is one call.
 *
 * @public
 * @param source - Binary glTF bytes with owned `ArrayBuffer` storage, or one implicit surface
 * @param options - Shared settings and the ordered views to render
 * @returns An ordered tuple whose IDs follow the input view tuple
 */
export const renderImages = async <const Options extends RenderImagesOptions>(
  source: RenderSource,
  options: StrictRenderImagesOptions<Options>,
): Promise<RenderedImagesResult<Options>> => {
  try {
    const raw = await renderManyRaw(sourceBytes(source), serializeImagesOptions(options));
    // Assembly is inside the funnel, as it is on the renderer façade: a
    // malformed timings payload is a renderer contract violation, not a
    // stray SyntaxError escaping the public taxonomy.
    return assembleRenderedImages(options, raw);
  } catch (error) {
    throw RenderError.from(error);
  }
};
