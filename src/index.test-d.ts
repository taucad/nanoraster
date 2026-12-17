import { expectTypeOf } from 'vitest';
import * as renderModule from '#index.js';

const { encodeRgbaWebp, renderImage, renderImages } = renderModule;
// `as const satisfies` replaces the deleted option-identity helpers: it keeps
// literal view IDs and formats while still rejecting misspelled or misplaced
// keys, and it costs no runtime call.
type ImageOptions = renderModule.RenderImageOptions;
type ImagesOptions = renderModule.RenderImagesOptions;
type RenderModule = typeof renderModule;
// The whole runtime surface, pinned as a set rather than as a list of names
// that must not leak: a denylist only catches internals somebody remembered to
// name, while an equality trips on *any* new export — leaked helper or
// intended addition — until it is spelled out here on purpose. Type-only
// exports are invisible to `keyof`, so this covers the value surface.
expectTypeOf<keyof RenderModule>().toEqualTypeOf<
  | 'RenderError'
  | 'createRenderer'
  | 'describeAdapter'
  | 'encodeRgbaWebp'
  | 'imageMimeTypes'
  | 'directionFromOrbit'
  | 'renderImage'
  | 'renderImageAmbientRange'
  | 'renderImageBloomRadiusRange'
  | 'renderImageBloomStrengthRange'
  | 'renderImageAnnotatedMinDimension'
  | 'renderImageBackgroundPattern'
  | 'renderImageDimensionRange'
  | 'renderImageEmitterLightGainRange'
  | 'renderImageEmitterThresholdRange'
  | 'renderImageEnvironmentCardFeatherRange'
  | 'renderImageEnvironmentCardRoundnessRange'
  | 'renderImageEnvironmentCardSizeRange'
  | 'renderImageEnvironmentIntensityRange'
  | 'renderImageExposureRange'
  | 'renderImageLabelMaxLength'
  | 'renderImageLabelPattern'
  | 'renderImageLineWidthRange'
  | 'renderImageLightColorRange'
  | 'renderImageMarginRange'
  | 'renderImageMaxEnvironmentCards'
  | 'renderImageMaxGradientStops'
  | 'renderImageMaxLights'
  | 'renderImageMaxPositionalLights'
  | 'renderImageMaxSections'
  | 'renderImagePositionalLightIntensityRange'
  | 'renderImageQualityRange'
  | 'renderImageRadianceRange'
  | 'renderImageRigExtentRange'
  | 'renderImageSpotAngleRange'
  | 'renderImageVerticalFieldOfViewRange'
  | 'renderImageViewIdPattern'
  | 'renderImageZoomRange'
  | 'renderImages'
  | 'renderImplicitMaxBisections'
  | 'renderImplicitMaxImages'
  | 'renderImplicitMaxSteps'
  | 'orbitFromDirection'
>();

const glb = new Uint8Array([1, 2, 3]);
void encodeRgbaWebp(new Uint8Array([128, 64, 32, 128]), {
  width: 1,
  height: 1,
  quality: 1,
  alpha: 'straight',
});

const vector: renderModule.RenderVector3 = [1, 2, 3];
expectTypeOf(vector).toEqualTypeOf<readonly [number, number, number]>();
const world = {
  up: '+z',
  forward: '-y',
  unit: 'millimeter',
} as const satisfies renderModule.RenderWorld;
expectTypeOf(world.up).toEqualTypeOf<'+z'>();
expectTypeOf<renderModule.RenderWorldAxis>().toEqualTypeOf<'+x' | '-x' | '+y' | '-y' | '+z' | '-z'>();

// The orbit pair is world-aware and Cartesian on the wire: angles never reach
// the request, they only produce the `direction` it already accepts.
const orbit = { azimuth: 45, elevation: 30 } as const satisfies renderModule.RenderOrbit;
expectTypeOf(renderModule.directionFromOrbit(orbit)).toEqualTypeOf<renderModule.RenderVector3>();
expectTypeOf(renderModule.directionFromOrbit(orbit, world)).toEqualTypeOf<renderModule.RenderVector3>();
expectTypeOf(renderModule.orbitFromDirection(vector)).toEqualTypeOf<renderModule.RenderOrbit>();
expectTypeOf(renderModule.orbitFromDirection(vector, world)).toEqualTypeOf<renderModule.RenderOrbit>();
void renderImage(glb, {
  format: 'png',
  world,
  camera: { framing: 'fit', direction: renderModule.directionFromOrbit(orbit, world) },
});
// @ts-expect-error orbit angles are not a camera field
void ({ framing: 'fit', azimuth: 45 } as const satisfies renderModule.RenderCamera);
void renderImage(glb, { format: 'png', world });
// @ts-expect-error the unreleased camera-specific tuple name was consolidated
expectTypeOf<renderModule.CameraVector>();

const primitive: renderModule.RenderPrimitiveReference = {
  nodeIndex: 2,
  meshIndex: 1,
  primitiveIndex: 0,
};
const sections = {
  planes: [{ point: [0, 0, 0], normal: [1, 0, 0] }],
  clipSurfaces: true,
} as const satisfies renderModule.RenderSections;
const adapterSections: renderModule.RenderSections = sections;
void renderImage(glb, {
  format: 'png',
  surfaces: true,
  lines: false,
  visiblePrimitives: [primitive],
  sections,
});
void renderImage(glb, { format: 'png', sections: adapterSections });
void renderImages(glb, { format: 'png', views: [{ id: 'selected', visiblePrimitives: [primitive] }] });
void renderImages(glb, { format: 'png', views: [{ id: 'empty', visiblePrimitives: [] }] });
void renderImages(glb, {
  format: 'png',
  views: [
    {
      id: 'invalid',
      visiblePrimitives: [
        {
          nodeIndex: 0,
          meshIndex: 0,
          primitiveIndex: 0,
          // @ts-expect-error deep unknown per-view primitive keys are rejected
          componentId: 'part',
        },
      ],
    },
  ],
});
expectTypeOf(renderModule.renderImageMaxSections).toEqualTypeOf<number>();

const singular = {
  format: 'webp',
  label: 'Isometric',
  axes: true,
  scaleBar: true,
} as const satisfies ImageOptions;
expectTypeOf(singular).toEqualTypeOf<{
  readonly format: 'webp';
  readonly label: 'Isometric';
  readonly axes: true;
  readonly scaleBar: true;
}>();
expectTypeOf(renderImage(glb, singular)).toEqualTypeOf<Promise<renderModule.RenderedImageFile>>();

type TauExportFileShape = {
  name: string;
  bytes: Uint8Array<ArrayBuffer>;
  mimeType: 'image/png' | 'image/webp' | 'image/jpeg' | 'application/octet-stream' | 'model/gltf-binary';
};
expectTypeOf<renderModule.RenderedImageFile>().toExtend<TauExportFileShape>();

const options = {
  format: 'png',
  axes: true,
  scaleBar: true,
  views: [
    { id: 'front', label: 'Front' },
    { id: 'top', label: 'Top' },
  ],
} as const satisfies ImagesOptions;
const rendered = renderImages(glb, options);
expectTypeOf(rendered).toEqualTypeOf<
  Promise<readonly [renderModule.RenderedImage<'front', 'png'>, renderModule.RenderedImage<'top', 'png'>]>
>();

const dynamicViews: renderModule.RenderImageView[] = [{ id: 'front' }];
const dynamic = renderImages(glb, { format: 'png', views: dynamicViews });
expectTypeOf(dynamic).toEqualTypeOf<Promise<readonly renderModule.RenderedImage<string, 'png'>[]>>();

// Per-view output overrides flow into each entry's mime type (R15), and
// timings: true adds typed timings to the result.
const ladder = renderImages(glb, {
  format: 'webp',
  views: [{ id: 'card' }, { id: 'hero', width: 1536, height: 804, format: 'png' }],
});
expectTypeOf(ladder).toEqualTypeOf<
  Promise<readonly [renderModule.RenderedImage<'card', 'webp'>, renderModule.RenderedImage<'hero', 'png'>]>
>();
declare const cardFile: Awaited<typeof ladder>[0]['file'];
expectTypeOf(cardFile.mimeType).toEqualTypeOf<'image/webp'>();
declare const heroFile: Awaited<typeof ladder>[1]['file'];
expectTypeOf(heroFile.mimeType).toEqualTypeOf<'image/png'>();

// `format: 'raw'` narrows to the octet-stream MIME type on the shared option
// and on a per-view override, so a mixed plan types each entry by its own kind.
void renderImage(glb, { format: 'raw', width: 640, height: 480 });
const mixed = renderImages(glb, {
  format: 'webp',
  views: [{ id: 'thumb' }, { id: 'frame', format: 'raw' }],
});
expectTypeOf(mixed).toEqualTypeOf<
  Promise<readonly [renderModule.RenderedImage<'thumb', 'webp'>, renderModule.RenderedImage<'frame', 'raw'>]>
>();
declare const thumbFile: Awaited<typeof mixed>[0]['file'];
expectTypeOf(thumbFile.mimeType).toEqualTypeOf<'image/webp'>();
declare const frameFile: Awaited<typeof mixed>[1]['file'];
expectTypeOf(frameFile.mimeType).toEqualTypeOf<'application/octet-stream'>();
expectTypeOf(frameFile.width).toEqualTypeOf<number>();
expectTypeOf(frameFile.height).toEqualTypeOf<number>();
const allRaw = renderImages(glb, {
  format: 'raw',
  views: [{ id: 'frame' }],
});
expectTypeOf(allRaw).toEqualTypeOf<Promise<readonly [renderModule.RenderedImage<'frame', 'raw'>]>>();
declare const sharedRawFile: Awaited<typeof allRaw>[0]['file'];
expectTypeOf(sharedRawFile.mimeType).toEqualTypeOf<'application/octet-stream'>();

const timed = renderImages(glb, {
  format: 'png',
  timings: true,
  views: [{ id: 'front' }],
});
expectTypeOf((await timed).timings).toEqualTypeOf<renderModule.RenderTimings>();
const untimed = await renderImages(glb, {
  format: 'png',
  views: [{ id: 'front' }],
});
// @ts-expect-error no timings without timings: true
void untimed.timings;

// Renderer handles mirror the module-level surface.
declare const renderer: renderModule.Renderer;
expectTypeOf(renderer.renderImage(glb, singular)).toEqualTypeOf<Promise<renderModule.RenderedImageFile>>();
expectTypeOf(renderer.renderImages(glb, options)).toEqualTypeOf<typeof rendered>();
expectTypeOf(renderer.dispose).toEqualTypeOf<() => void>();
expectTypeOf(renderer[Symbol.dispose]).toEqualTypeOf<() => void>();
expectTypeOf(renderModule.createRenderer()).toEqualTypeOf<Promise<renderModule.Renderer>>();
// The probe answers "none" with a value, and takes an optional cause as its
// third and last constructor argument.
expectTypeOf(renderModule.describeAdapter()).toEqualTypeOf<Promise<renderModule.AdapterInfo | undefined>>();
expectTypeOf(renderModule.RenderError).toBeConstructibleWith('parse', 'parse: bad', new Error('x'));
expectTypeOf(renderModule.createRenderer({ powerPreference: 'low-power' })).toEqualTypeOf<
  Promise<renderModule.Renderer>
>();
// @ts-expect-error unknown power preference
void renderModule.createRenderer({ powerPreference: 'turbo' });

// @ts-expect-error empty literal view tuples are rejected
void renderImages(glb, { format: 'png', views: [] });
void renderImages(glb, {
  format: 'png',
  views: [
    {
      id: 'front',
      // @ts-expect-error axes is shared, not per view
      axes: true,
    },
  ],
});
void renderImages(glb, {
  format: 'png',
  world,
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  views: [
    {
      id: 'front',
      // @ts-expect-error world is shared, not per view
      world,
    },
  ],
});
// A label's presence is its own switch: it stands alone, and a batch labels
// whichever views it chooses to.
void ({ format: 'png', label: 'Isometric' } as const satisfies ImageOptions);
const fixedCamera = {
  framing: 'fixed',
  position: [4, 3, 2],
  target: [0, 0, 0],
  up: [0, 1, 0],
  projection: { kind: 'perspective', verticalFieldOfView: 35, zoom: 1.5 },
  clipping: { near: 0.1, far: 100 },
} as const satisfies renderModule.RenderCamera;
expectTypeOf(fixedCamera.position).toEqualTypeOf<readonly [4, 3, 2]>();
void renderImage(glb, { format: 'png', camera: fixedCamera, lineWidth: 1 });
void ({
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
    { id: 'top' },
  ],
} as const satisfies ImagesOptions);
void renderImages(glb, {
  format: 'png',
  views: [
    {
      id: 'front',
      // @ts-expect-error scaleBar is shared, not per view
      scaleBar: true,
    },
  ],
});
void renderImages(glb, {
  format: 'png',
  views: [
    {
      id: 'front',
      // @ts-expect-error presentation state is shared across a batch
      surfaces: false,
    },
  ],
});
void ({
  format: 'png',
  // @ts-expect-error singular label is not a batch-level property
  label: 'Front',
  views: [{ id: 'front' }],
} as const satisfies ImagesOptions);
// Per-view output overrides are part of the plan-entry schema (R15).
void ({
  format: 'png',
  views: [{ id: 'front', format: 'webp' }],
} as const satisfies ImagesOptions);
void ({
  format: 'png',
  // @ts-expect-error unknown per-view format
  views: [{ id: 'front', format: 'gif' }],
} as const satisfies ImagesOptions);
void ({
  format: 'png',
  // @ts-expect-error removed angle fields are not part of the camera contract
  phi: 90,
  views: [{ id: 'front' }],
} as const satisfies ImagesOptions);
void ({
  format: 'png',
  views: [
    {
      id: 'front',
      camera: {
        framing: 'fixed',
        position: [0, 0, 1],
        target: [0, 0, 0],
        up: [0, 1, 0],
        // @ts-expect-error fixed orthographic cameras require verticalSpan
        projection: {
          kind: 'orthographic',
        },
      },
    },
  ],
} as const satisfies ImagesOptions);
void ({
  format: 'png',
  views: [
    {
      id: 'front',
      camera: {
        framing: 'fit',
        // @ts-expect-error fitted cameras do not accept position
        position: [0, 0, 1],
      },
    },
  ],
} as const satisfies ImagesOptions);
void renderImages(glb, {
  format: 'png',
  views: [
    {
      id: 'front',
      camera: {
        framing: 'fixed',
        position: [0, 0, 1],
        target: [0, 0, 0],
        up: [0, 1, 0],
        projection: {
          kind: 'perspective',
          // @ts-expect-error deep unknown projection keys are rejected by generic calls
          fov: 45,
        },
      },
    },
  ],
});
// @ts-expect-error misspelled singular option
void ({ format: 'png', axis: true } as const satisfies ImageOptions);
void ({
  format: 'png',
  // @ts-expect-error misspelled plural option
  axis: true,
  views: [{ id: 'front' }],
} as const satisfies ImagesOptions);
// @ts-expect-error missing singular format
void ({ axes: true } as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  lighting: 'studio',
  views: [{ id: 'front' }],
});
const lit = {
  format: 'png',
  lighting: {
    lights: [{ direction: [-0.45, 0.61, 0.63], color: [2.09, 2.09, 2.09] }],
    ambient: 0.02,
    environment: 'studio',
    space: 'world',
    exposure: 1.5,
  },
} as const satisfies ImageOptions;
expectTypeOf(lit.lighting).toExtend<renderModule.RenderLighting | undefined>();
// The Tau viewer's softbox studio, written as Tau maps it: field for field.
const viewerRig = {
  format: 'png',
  lighting: {
    headlamp: { intensity: 1.5, rightOffset: 2, upOffset: 2 },
    ambient: 0.036605636,
    environment: {
      intensity: 1,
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
        { direction: [0, 0.966, 0.259], size: [40, 30], radiance: 2.5, rollDegrees: 10 },
      ],
    },
  },
} as const satisfies ImageOptions;
expectTypeOf(viewerRig.lighting.headlamp).toExtend<renderModule.RenderHeadlamp>();
expectTypeOf(viewerRig.lighting.environment).toExtend<renderModule.RenderAnalyticEnvironment>();
expectTypeOf(viewerRig.lighting.environment).toExtend<renderModule.RenderEnvironment>();
expectTypeOf(viewerRig.lighting.environment.surround).toExtend<renderModule.RenderEnvironmentSurround>();
expectTypeOf(viewerRig.lighting.environment.cards[1]).toExtend<renderModule.RenderEnvironmentCard>();
const roomAtIntensity = {
  format: 'png',
  lighting: { environment: { preset: 'room', intensity: 0.3 } },
} as const satisfies ImageOptions;
expectTypeOf(roomAtIntensity.lighting.environment).toExtend<renderModule.RenderEnvironmentPreset>();
void ({ format: 'png', lighting: { environment: 'room' } } as const satisfies ImageOptions);
expectTypeOf<renderModule.RenderEnvironment>().toEqualTypeOf<
  renderModule.RenderEnvironmentPreset | renderModule.RenderAnalyticEnvironment
>();
expectTypeOf<renderModule.RenderLightingRig['lights']>().toEqualTypeOf<
  readonly renderModule.RenderLight[] | undefined
>();
void ({
  format: 'png',
  lighting: {
    // @ts-expect-error unknown headlamp property
    headlamp: { leftOffset: 1 },
  },
} as const satisfies ImageOptions);
void ({
  format: 'png',
  lighting: {
    // @ts-expect-error a card size has two sides
    environment: { cards: [{ direction: [1, 1, 1], size: [1, 1, 1], radiance: 1 }] },
  },
} as const satisfies ImageOptions);
void ({
  format: 'png',
  lighting: {
    // @ts-expect-error placed cards are gone: a card is a direction and an angular size
    environment: { cards: [{ position: [1, 1, 1], size: [1, 1], intensity: 1 }] },
  },
} as const satisfies ImageOptions);
void ({
  format: 'png',
  lighting: {
    // @ts-expect-error only the view space is supported
    environment: { preset: 'room', space: 'world' },
  },
} as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  lighting: {
    // @ts-expect-error an environment object states its content: preset, surround or cards
    environment: { intensity: 1 },
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  lighting: {
    // @ts-expect-error a preset carries no cards
    environment: { preset: 'room', cards: [] },
  },
  views: [{ id: 'front' }],
});
void renderImage(glb, {
  format: 'png',
  lighting: {
    // @ts-expect-error an environment object states its content: preset, surround or cards
    environment: { intensity: 1 },
  },
});
void renderImage(glb, {
  format: 'png',
  lighting: {
    // @ts-expect-error a preset carries no cards
    environment: { preset: 'room', cards: [] },
  },
});
const typedSurroundOnly: renderModule.RenderAnalyticEnvironment = {
  surround: { zenith: 1, horizon: 0.5, nadir: 0.1 },
};
const typedCardsOnly: renderModule.RenderAnalyticEnvironment = {
  cards: [{ direction: [0, 1, 0], size: [20, 20], radiance: 4 }],
};
const typedEnvironment: renderModule.RenderEnvironment = typedSurroundOnly;
// A value typed with the exported types keeps its type in batch calls.
for (const environment of [typedSurroundOnly, typedCardsOnly, typedEnvironment]) {
  void renderImages(glb, { format: 'png', lighting: { environment }, views: [{ id: 'front' }] });
  void renderImage(glb, { format: 'png', lighting: { environment } });
}
void renderImages(glb, {
  format: 'png',
  lighting: {
    environment: {
      cards: [
        {
          direction: [1, 1, 1],
          size: [1, 1],
          radiance: 1,
          // @ts-expect-error deep unknown card keys are rejected by generic calls
          form: 'circle',
        },
      ],
    },
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  lighting: {
    environment: {
      // @ts-expect-error deep unknown surround keys are rejected by generic calls
      surround: { zenith: 1, horizon: 0.5, nadir: 0.1, sky: 1 },
    },
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  lighting: {
    headlamp: {
      intensity: 1,
      // @ts-expect-error deep unknown headlamp keys are rejected by generic calls
      distance: 2,
    },
  },
  views: [{ id: 'front' }],
});
void ({
  format: 'png',
  // @ts-expect-error unknown preset name
  lighting: 'sunset',
} as const satisfies ImageOptions);
void ({
  format: 'png',
  lighting: {
    lights: [],
    // @ts-expect-error misspelled rig property
    ambien: 0.02,
  },
} as const satisfies ImageOptions);
void ({
  format: 'png',
  // @ts-expect-error direction needs three components
  lighting: { lights: [{ direction: [0, 1], color: [1, 1, 1] }] },
} as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  lighting: {
    lights: [
      {
        direction: [0, 1, 0],
        color: [1, 1, 1],
        // @ts-expect-error deep unknown light keys are rejected by generic calls
        intensity: 2,
      },
    ],
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  visiblePrimitives: [
    {
      nodeIndex: 0,
      meshIndex: 0,
      primitiveIndex: 0,
      // @ts-expect-error deep unknown primitive keys are rejected by generic calls
      componentId: 'part',
    },
  ],
  views: [{ id: 'front' }],
});
void ({
  format: 'png',
  lighting: {
    lights: [],
    // @ts-expect-error unknown environment name
    environment: 'sunset',
  },
  views: [{ id: 'front' }],
} as const satisfies ImagesOptions);
void renderImages(glb, { format: 'png', views: [{ id: 'front', width: 320 }] });
// @ts-expect-error missing view id
void ({ format: 'png', views: [{}] } as const satisfies ImagesOptions);
const occluded = {
  format: 'png',
  ao: {
    radiusPixels: 12,
    intensity: 0.75,
    distanceFalloff: 0.5,
    falloffEndRatio: 22,
    falloffRange: 0.8,
    denoiseDepthTolerance: 0.1,
    samples: 16,
    resolutionScale: 0.5,
  },
} as const satisfies ImageOptions;
expectTypeOf(occluded.ao).toExtend<renderModule.RenderAmbientOcclusion | undefined>();
expectTypeOf<renderModule.RenderAmbientOcclusion['samples']>().toEqualTypeOf<number | undefined>();
void renderImages(glb, {
  format: 'png',
  ao: {
    samples: 30,
    // @ts-expect-error deep unknown AO keys are rejected by generic calls
    thickness: 2,
  },
  views: [{ id: 'front' }],
});
const glowing = {
  format: 'png',
  emitters: { threshold: 0.6 },
  bloom: { strength: 0.8, radius: 0.4 },
} as const satisfies ImageOptions;
expectTypeOf(glowing.bloom).toExtend<ImageOptions['bloom']>();
expectTypeOf<ImageOptions['bloom']>().toEqualTypeOf<boolean | renderModule.RenderBloom | undefined>();
expectTypeOf<renderModule.RenderEmitters['threshold']>().toEqualTypeOf<number | undefined>();
void ({ format: 'png', bloom: true } as const satisfies ImageOptions);
// @ts-expect-error bloom takes a boolean or an object
void ({ format: 'png', bloom: 'on' } as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  bloom: {
    strength: 1,
    // @ts-expect-error deep unknown bloom keys are rejected by generic calls
    threshold: 0,
  },
  emitters: {
    threshold: 1,
    // @ts-expect-error deep unknown emitter keys are rejected by generic calls
    gain: 30,
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, { format: 'png', bloom: false, views: [{ id: 'front' }] });
const grounded = {
  format: 'png',
  ground: { color: '#1B2230', shadow: { opacity: 0.5, gamma: 1 }, light: false, pool: { strength: 0.12 } },
} as const satisfies ImageOptions;
expectTypeOf(grounded.ground).toExtend<ImageOptions['ground']>();
expectTypeOf<ImageOptions['ground']>().toEqualTypeOf<boolean | renderModule.RenderGround | undefined>();
expectTypeOf<renderModule.RenderGround['pool']>().toEqualTypeOf<
  boolean | renderModule.RenderGroundPool | undefined
>();
void ({ format: 'png', ground: true } as const satisfies ImageOptions);
// @ts-expect-error ground takes a boolean or an object
void ({ format: 'png', ground: 'dark' } as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  ground: {
    shadow: {
      opacity: 0.5,
      // @ts-expect-error deep unknown ground part keys are rejected by generic calls
      blur: 1,
    },
    // @ts-expect-error deep unknown ground keys are rejected by generic calls
    scheme: 'dark',
  },
  views: [{ id: 'front' }],
});
const backdrop = {
  format: 'png',
  background: {
    kind: 'linear',
    stops: [
      { offset: 0, color: '#19191C' },
      { offset: 0.3, color: [0.11, 0.12, 0.13, 1] },
      { offset: 1, color: '#2F3035' },
    ],
  },
} as const satisfies ImageOptions;
expectTypeOf(backdrop.background).toExtend<renderModule.RenderGradient>();
expectTypeOf<ImageOptions['background']>().toEqualTypeOf<
  renderModule.RenderColor | renderModule.RenderGradient | undefined
>();
expectTypeOf<renderModule.RenderGradientStop['color']>().toEqualTypeOf<renderModule.RenderColor>();
expectTypeOf<ImageOptions['lineColor']>().toEqualTypeOf<renderModule.RenderColor | undefined>();
const oneStop = { kind: 'linear', stops: [{ offset: 0, color: '#000000' }] } as const;
// @ts-expect-error a gradient needs at least two stops
void ({ format: 'png', background: oneStop } as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  background: {
    kind: 'linear',
    // @ts-expect-error deep unknown gradient keys are rejected by generic calls
    repeat: true,
    stops: [
      { offset: 0, color: '#000000' },
      { offset: 1, color: '#FFFFFF' },
    ],
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  background: {
    kind: 'linear',
    stops: [
      { offset: 0, color: '#000000' },
      // @ts-expect-error deep unknown stop keys are rejected by generic calls
      { offset: 1, color: '#FFFFFF', hint: 0.5 },
    ],
  },
  views: [{ id: 'front' }],
});
const derivedLights = {
  format: 'png',
  emitters: { lights: { gain: 30, maxLights: 4, patchDirectionality: 0.35 } },
} as const satisfies ImageOptions;
expectTypeOf(derivedLights.emitters.lights).toExtend<renderModule.RenderEmitterLights>();
expectTypeOf<renderModule.RenderEmitters['lights']>().toEqualTypeOf<
  boolean | renderModule.RenderEmitterLights | undefined
>();
void ({ format: 'png', emitters: { lights: true } } as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  emitters: {
    lights: {
      gain: 30,
      // @ts-expect-error deep unknown emitter-light keys are rejected by generic calls
      limit: 2,
    },
  },
  views: [{ id: 'front' }],
});
const positionalRig = {
  format: 'png',
  lighting: {
    space: 'world',
    lights: [
      { direction: [0, 1, 0], color: [1, 1, 1] },
      { kind: 'point', position: [0, 0, 2], color: [1, 0.8, 0.6], intensity: 40 },
      {
        kind: 'spot',
        position: [0, 2, 0],
        direction: [0, -1, 0],
        color: [1, 1, 1],
        intensity: 40,
        angle: 30,
        penumbra: 0.5,
      },
    ],
  },
} as const satisfies ImageOptions;
expectTypeOf(positionalRig.lighting.lights[1]).toExtend<renderModule.RenderPointLight>();
expectTypeOf(positionalRig.lighting.lights[2]).toExtend<renderModule.RenderSpotLight>();
expectTypeOf<renderModule.RenderLight>().toEqualTypeOf<
  renderModule.RenderDirectionalLight | renderModule.RenderPointLight | renderModule.RenderSpotLight
>();
void ({
  format: 'png',
  lighting: {
    // @ts-expect-error a point light has a position, not a direction
    lights: [{ kind: 'point', direction: [0, 1, 0], color: [1, 1, 1], intensity: 1 }],
  },
} as const satisfies ImageOptions);
void renderImages(glb, {
  format: 'png',
  lighting: {
    lights: [
      {
        kind: 'point',
        position: [0, 0, 1],
        color: [1, 1, 1],
        intensity: 1,
        // @ts-expect-error a point light has no cone
        angle: 30,
      },
    ],
  },
  views: [{ id: 'front' }],
});
void renderImages(glb, {
  format: 'png',
  lighting: {
    lights: [
      { direction: [0, 1, 0], color: [1, 1, 1] },
      { kind: 'point', position: [0, 0, 1], color: [1, 1, 1], intensity: 1 },
      { kind: 'spot', position: [0, 1, 0], direction: [0, -1, 0], color: [1, 1, 1], intensity: 1 },
    ],
  },
  views: [{ id: 'front' }],
});
const toneMapped = { format: 'png', toneMapping: 'aces' } as const satisfies ImageOptions;
expectTypeOf(toneMapped.toneMapping).toExtend<ImageOptions['toneMapping']>();
expectTypeOf<ImagesOptions['toneMapping']>().toEqualTypeOf<
  'neutral' | 'aces' | 'linear' | 'none' | undefined
>();
void ({
  format: 'png',
  // @ts-expect-error unknown tone mapping operator
  toneMapping: 'agx',
} as const satisfies ImageOptions);

// An implicit surface is a render source beside GLB bytes, on every render
// entry point; its images are a tagged union on `dimension`.
const implicitSurface = {
  wgsl: 'fn sdf(p: vec3f) -> f32 { return length(p) - 0.5; }',
  bounds: { min: [-1, -1, -1], max: [1, 1, 1] },
  parameters: { radius: 0.5 },
  material: { color: [0.8, 0.2, 0.2], roughness: 0.4 },
  maxSteps: renderModule.renderImplicitMaxSteps,
  stepScale: 0.8,
  march: {
    bisections: renderModule.renderImplicitMaxBisections,
    unresolved: 'surface',
    relaxation: 1.4,
    normalOffset: 0.02,
    gradient: true,
  },
  images: [
    {
      dimension: '2d',
      format: 'rgba8unorm-srgb',
      size: [2, 2],
      texels: new Uint8Array(16),
      address: 'repeat',
    },
    { dimension: '3d', format: 'r16float', size: [2, 2, 2], texels: new Uint8Array(16), filter: 'nearest' },
  ],
} as const satisfies renderModule.RenderImplicitSurface;
const implicitSource = { implicit: implicitSurface } satisfies renderModule.RenderSource;
expectTypeOf(
  renderImage(implicitSource, { format: 'png' }),
).resolves.toEqualTypeOf<renderModule.RenderedImageFile>();
void renderImages(implicitSource, { format: 'png', views: [{ id: 'front' }] });
expectTypeOf<renderModule.RenderImplicitImageFormat>().toEqualTypeOf<
  'r8unorm' | 'rgba8unorm' | 'rgba8unorm-srgb' | 'r16float' | 'rgba16float'
>();
expectTypeOf<renderModule.RenderFailureCode>().extract<'shader'>().toEqualTypeOf<'shader'>();
// @ts-expect-error a 2D image takes two sides
const flatVolume: renderModule.RenderImplicitImage = {
  dimension: '2d',
  format: 'r8unorm',
  size: [1, 1, 1],
  texels: new Uint8Array(1),
};
void flatVolume;
expectTypeOf<NonNullable<renderModule.RenderImplicitMarch['unresolved']>>().toEqualTypeOf<
  'background' | 'surface'
>();
expectTypeOf<renderModule.RenderImplicitSurface['march']>().toEqualTypeOf<
  renderModule.RenderImplicitMarch | undefined
>();
// @ts-expect-error an unresolved ray is background or surface, nothing else
const missedRay: renderModule.RenderImplicitMarch = { unresolved: 'miss' };
void missedRay;
// @ts-expect-error a source gradient is turned on, not named
const namedGradient: renderModule.RenderImplicitMarch = { gradient: 'grad' };
void namedGradient;
// @ts-expect-error a source is GLB bytes or `{ implicit }`, nothing else
void renderImage({ wgsl: implicitSurface.wgsl }, { format: 'png' });
