import { existsSync, globSync, readFileSync, statSync } from 'node:fs';
import { resolve } from 'node:path';

import { createGenerator, type GeneratedDoc } from 'fumadocs-typescript';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

import { llmStringifyMdx } from './lib/llm-stringify-mdx';

const ROOT = resolve(import.meta.dirname, '..');
const sourcePath = resolve(ROOT, 'src/index.ts');
const program = ts.createProgram([sourcePath], {
  module: ts.ModuleKind.NodeNext,
  moduleResolution: ts.ModuleResolutionKind.NodeNext,
  target: ts.ScriptTarget.ESNext,
});
const checker = program.getTypeChecker();
const file = program.getSourceFile(sourcePath);
if (!file) throw new Error(`missing public entrypoint: ${sourcePath}`);
const moduleSymbol = checker.getSymbolAtLocation(file);
if (!moduleSymbol) throw new Error(`public entrypoint has no module symbol: ${sourcePath}`);
const exported = checker.getExportsOfModule(moduleSymbol).map(({ name }) => name);
const pagePaths = globSync('content/docs/**/*.mdx', { cwd: import.meta.dirname });
const pages = pagePaths.map((path) => readFileSync(resolve(import.meta.dirname, path), 'utf8')).join('\n');
const hasWholeToken = (content: string, name: string): boolean => {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/gu, '\\$&');
  return new RegExp(`(?:^|[^$\\p{ID_Continue}])${escaped}(?:$|[^$\\p{ID_Continue}])`, 'u').test(content);
};
const generator = createGenerator({ tsconfigPath: resolve(import.meta.dirname, 'tsconfig.json') });
const tableNames = [
  'RenderedImageFile',
  'RenderedImage',
  'RenderImageOptions',
  'RenderImagesOptions',
  'RenderImageView',
  'RenderAmbientOcclusion',
  'RenderEmitters',
  'RenderEmitterLights',
  'RenderBloom',
  'RenderGround',
  'RenderGroundShadow',
  'RenderGroundContact',
  'RenderGroundLight',
  'RenderGroundOcclusion',
  'RenderGroundPool',
  'RenderGradient',
  'RenderGradientStop',
  'RenderLightingRig',
  'RenderHeadlamp',
  'RenderEnvironmentPreset',
  'RenderAnalyticEnvironment',
  'RenderEnvironmentSurround',
  'RenderEnvironmentCard',
  'RenderDirectionalLight',
  'RenderPointLight',
  'RenderSpotLight',
  'CreateRendererOptions',
  'EncodeRgbaWebpOptions',
  'AdapterInfo',
  'RenderTimings',
  'RenderViewTimings',
  'RenderSectionSourceTimings',
] as const;
const expectedFields: Record<(typeof tableNames)[number], readonly string[]> = {
  RenderedImageFile: ['name', 'bytes', 'mimeType', 'width', 'height'],
  RenderedImage: ['id', 'file'],
  RenderImageOptions: [
    'format',
    'width',
    'height',
    'quality',
    'world',
    'lineWidth',
    'surfaces',
    'lines',
    'visiblePrimitives',
    'sections',
    'background',
    'lineColor',
    'axes',
    'scaleBar',
    'lighting',
    'ao',
    'emitters',
    'bloom',
    'ground',
    'toneMapping',
    'label',
    'camera',
  ],
  RenderImagesOptions: [
    'format',
    'width',
    'height',
    'quality',
    'world',
    'lineWidth',
    'surfaces',
    'lines',
    'visiblePrimitives',
    'sections',
    'background',
    'lineColor',
    'axes',
    'scaleBar',
    'lighting',
    'ao',
    'emitters',
    'bloom',
    'ground',
    'toneMapping',
    'timings',
    'views',
  ],
  RenderImageView: ['id', 'visiblePrimitives', 'label', 'camera', 'width', 'height', 'format', 'quality'],
  RenderAmbientOcclusion: [
    'radiusPixels',
    'intensity',
    'distanceFalloff',
    'falloffEndRatio',
    'falloffRange',
    'denoiseDepthTolerance',
    'samples',
    'resolutionScale',
  ],
  RenderEmitters: ['threshold', 'lights'],
  RenderEmitterLights: ['gain', 'maxLights', 'patchDirectionality'],
  RenderBloom: ['strength', 'radius'],
  RenderGround: [
    'color',
    'shadow',
    'contact',
    'light',
    'occlusion',
    'pool',
    'grounded',
    'floating',
    'horizonFade',
  ],
  RenderGroundShadow: ['opacity', 'gamma'],
  RenderGroundContact: ['opacity'],
  RenderGroundLight: ['color', 'opacity', 'falloff', 'minFalloff', 'extent'],
  RenderGroundOcclusion: ['strength', 'falloff', 'upward'],
  RenderGroundPool: ['exposure', 'strength', 'extent'],
  RenderGradient: ['kind', 'angle', 'stops'],
  RenderGradientStop: ['offset', 'color'],
  RenderLightingRig: ['lights', 'headlamp', 'ambient', 'environment', 'space', 'exposure'],
  RenderHeadlamp: ['intensity', 'rightOffset', 'upOffset'],
  RenderEnvironmentPreset: ['preset', 'intensity', 'space', 'surround', 'cards'],
  RenderAnalyticEnvironment: ['surround', 'cards', 'intensity', 'space', 'preset'],
  RenderEnvironmentSurround: ['zenith', 'horizon', 'nadir'],
  RenderEnvironmentCard: ['direction', 'size', 'radiance', 'roundness', 'featherDegrees', 'rollDegrees'],
  RenderDirectionalLight: ['kind', 'direction', 'color'],
  RenderPointLight: ['kind', 'position', 'color', 'intensity'],
  RenderSpotLight: ['position', 'color', 'intensity', 'kind', 'direction', 'angle', 'penumbra'],
  CreateRendererOptions: ['powerPreference'],
  EncodeRgbaWebpOptions: ['width', 'height', 'quality', 'alpha'],
  AdapterInfo: ['backend', 'name', 'deviceType'],
  RenderTimings: [
    'parse',
    'setup',
    'capBuild',
    'upload',
    'peakReadbackBytes',
    'glbParses',
    'adapterDeviceRequests',
    'pipelineSets',
    'presentationBuilds',
    'sceneUploads',
    'targetAllocations',
    'views',
    'sections',
  ],
  RenderViewTimings: ['id', 'render', 'overlay', 'encode'],
  RenderSectionSourceTimings: [
    'plane',
    'nodeIndex',
    'meshIndex',
    'primitiveIndex',
    'certified',
    'closedLoops',
    'openChains',
  ],
};
const defaults = {
  width: '768',
  height: '432',
  quality: '0.92 (jpeg), 1 (webp)',
  world: 'glTF world',
  lineWidth: '3',
  surfaces: 'true',
  lines: 'true',
  visiblePrimitives: 'all',
  sections: 'disabled',
  background: 'transparent',
  lineColor: 'authored colours',
  axes: 'false',
  scaleBar: 'false',
  lighting: "'studio'",
  ao: 'enabled',
  emitters: 'threshold 0.6',
  bloom: 'off',
  ground: 'off',
  toneMapping: "'neutral'",
} as const;

const generateDoc = async (name: (typeof tableNames)[number]): Promise<GeneratedDoc> => {
  const [document] = await generator.generateTypeTable(
    { path: 'content/docs/props.ts', name },
    { basePath: import.meta.dirname },
  );
  return document;
};

const stringifyDoc = (document: GeneratedDoc): string => {
  const output = llmStringifyMdx({
    type: 'mdxJsxFlowElement',
    name: 'TypeTable',
    attributes: [
      {
        type: 'mdxJsxAttribute',
        name: 'type',
        value: { type: 'mdxJsxAttributeValueExpression', value: JSON.stringify(document) },
      },
    ],
  });
  if (!output) throw new Error(`failed to stringify ${document.name}`);
  return output;
};

describe('API documentation coverage', () => {
  it('assigns every public export to exactly one named reference section', () => {
    const headings = [...pages.matchAll(/^### `([^`]+)`$/gmu)].map((match) => match[1]);
    expect(headings.toSorted()).toEqual(exported.toSorted());
  });

  it('uses generated tables only for record-like public types', () => {
    const targets = [...pages.matchAll(/<auto-type-table\b[^>]*\bname="([^"]+)"[^>]*\/>/gu)].map(
      (match) => match[1],
    );
    expect(targets.toSorted()).toEqual(tableNames.toSorted());
  });

  it('generates only the intended, documented fields', async () => {
    for (const name of tableNames) {
      const document = await generateDoc(name);
      expect(document.entries.map((entry) => entry.name)).toEqual(expectedFields[name]);
      expect(document.entries.every((entry) => entry.description.trim().length > 0)).toBe(true);
      expect(document.entries.map((entry) => entry.name)).not.toContain('toString');
      expect(document.entries.map((entry) => entry.name)).not.toContain('map');
    }
  });

  it('publishes every runtime default through generated JSDoc', async () => {
    for (const name of ['RenderImageOptions', 'RenderImagesOptions'] as const) {
      const document = await generateDoc(name);
      for (const [field, expected] of Object.entries(defaults)) {
        const entry = document.entries.find(({ name: entryName }) => entryName === field);
        expect(entry?.tags.find(({ name: tagName }) => tagName === 'default')?.text).toBe(expected);
      }
    }
  });

  it('stringifies exact types as tight CommonMark property lists', async () => {
    const output = (await Promise.all(tableNames.map(generateDoc))).map(stringifyDoc).join('\n\n');
    expect(output).toContain('`Uint8Array<ArrayBuffer>`');
    expect(output).toContain('`RenderColor | RenderGradient | undefined`');
    expect(output).toContain('default `0.92 (jpeg), 1 (webp)`');
    expect(output).not.toContain('<TypeTable');
    expect(output).not.toContain('<br>');
    expect(output).not.toContain('\\|');
    expect(output).not.toContain('**`toString`**');
  });
});

const staticOutputTest = process.env['VERIFY_STATIC_OUTPUT'] === 'true' ? it : it.skip;

describe('static agent documentation', () => {
  staticOutputTest('emits complete Markdown endpoints and a smaller API page', () => {
    const output = resolve(import.meta.dirname, 'out');
    expect(existsSync(output)).toBe(true);
    const files = globSync('**/*', { cwd: output });
    expect(files).toContain('llms.txt');
    expect(files).toContain('llms-full.txt');
    const slugs = [
      'install',
      'tutorial',
      'guides/render-multiple-views',
      'guides/frame-the-model',
      'guides/choose-visible-geometry',
      'guides/render-section-views',
      'how-it-works',
      'api',
    ];
    expect(files).toContain('docs.mdx');
    for (const slug of slugs) expect(files).toContain(`docs/${slug}.mdx`);
    expect(files.some((file) => file.startsWith('llms.mdx'))).toBe(false);
    expect(files.some((file) => file.startsWith('docs/md'))).toBe(false);

    for (const path of ['docs.mdx', ...slugs.map((slug) => `docs/${slug}.mdx`)]) {
      const projection = readFileSync(resolve(output, path), 'utf8');
      expect(projection.startsWith('# ')).toBe(true);
      expect(projection).toContain('Canonical page: https://www.nanoraster.xyz');
      const relative = [...projection.matchAll(/\]\(([^)\s]*)\)/gu)].map((match) => match[1]);
      expect(relative.filter((target) => !/^(?:https?:|#)/u.test(target))).toEqual([]);
    }

    const headers = readFileSync(resolve(output, '_headers'), 'utf8');
    expect(headers).toContain('/docs/*.mdx\n  Content-Type: text/markdown; charset=utf-8');
    expect(headers).toContain('/docs.mdx\n  Content-Type: text/markdown; charset=utf-8');
    const redirects = readFileSync(resolve(output, '_redirects'), 'utf8')
      .split('\n')
      .filter((line) => line !== '' && !line.startsWith('#'));
    expect(redirects).toEqual(['/docs/md/index /docs.mdx 301', '/docs/md/* /docs/:splat.mdx 301']);

    const full = readFileSync(resolve(output, 'llms-full.txt'), 'utf8');
    for (const name of exported) expect(hasWholeToken(full, name)).toBe(true);
    expect(full).toContain('`Uint8Array<ArrayBuffer>`');
    expect(full).toContain('RenderColor | RenderGradient | undefined');
    expect(full).not.toContain('<TypeTable');
    expect(full).not.toContain('<br>');
    expect(full).not.toContain('\\|');
    expect(full).not.toContain('**`toString`**');

    const index = readFileSync(resolve(output, 'llms.txt'), 'utf8');
    const links = [...index.matchAll(/\]\(([^)\s]*)\)/gu)].map((match) => match[1]);
    expect(links.length).toBeGreaterThan(0);
    expect(links.every((link) => link.startsWith('https://www.nanoraster.xyz/docs'))).toBe(true);
    expect(links.every((link) => link.endsWith('.mdx'))).toBe(true);
    expect(links).toContain('https://www.nanoraster.xyz/docs.mdx');

    for (const route of ['llms.txt', 'llms-full.txt']) {
      const metadata = JSON.parse(
        readFileSync(resolve(import.meta.dirname, `.next/server/app/${route}.meta`), 'utf8'),
      ) as { readonly headers: { readonly 'content-type': string } };
      expect(metadata.headers['content-type']).toBe('text/markdown; charset=utf-8');
    }

    const apiHtml = resolve(output, 'docs/api.html');
    // Public AO and per-view selection fields bring the generated page to 835,243 bytes;
    // the per-source section timings table brings it to 860,310 on CI (855,064 locally);
    // the `lineColor` option brings it to 863,998 on CI;
    // the GTAO controls add 14,412 bytes (858,795 to 873,207 locally), about 878,410 on CI;
    // `toneMapping` adds 9,807 (883,014 locally), about 888,217 on CI;
    // the headlamp, light-card and environment tables and their four bounds add
    // 52,724 (935,738 locally), about 940,941 on CI;
    // `falloffEndRatio` and `falloffRange` in place of `thicknessRatio` bring it to 944,221 on CI;
    // the analytic environment's preset, environment, surround and card tables in place of the
    // light-card and environment tables, with five constants in place of two, bring it to 999,561 on CI;
    // the `never` fields that keep a preset and an analytic environment exclusive bring it to 1,007,152 on CI;
    // the `emitters` and `bloom` options, their two tables and three bounds bring it to 1,041,849 on CI;
    // point and spot lights and `emitters.lights`, the directional, point, spot and emitter-light
    // tables in place of the light table, and four bounds bring it to 1,107,879 on CI;
    // `RenderColor`, the gradient and gradient-stop tables and one bound bring it to 1,129,381 to
    // 1,135,847 on CI;
    // the `ground` option and its ground, shadow, contact, light, occlusion and pool tables bring it
    // to 1,226,891 locally;
    // the implicit-surface source, surface, image and image-format sections, the `shader` code
    // row and two constants bring it to 1,293,305 locally, 1,300,725 on CI;
    // the `RenderImplicitMarch` section and the `renderImplicitMaxBisections` row and heading bring
    // it to 1,310,862 on CI.
    expect(statSync(apiHtml).size).toBeLessThan(1_320_000);

    const optionsHtml = readFileSync(apiHtml, 'utf8');
    expect(optionsHtml).toContain('aria-label="RenderImageOptions properties"');
    expect(optionsHtml).toContain('aria-expanded="false"');
    expect(optionsHtml).toContain('Expand all');
    expect(optionsHtml).not.toContain('<table id="type-table-');
  });
});
