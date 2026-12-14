/** Consumer options and strict wire serialization for image rendering. */

import type { ImageFormat, RenderedImageFile } from '#image-file.js';
import { defaultHeight, defaultWidth } from '#image-file.js';

/**
 * One directional light.
 *
 * @public
 */
export type RenderDirectionalLight = {
  /** The light's kind; may be omitted. */
  readonly kind?: 'directional';
  /**
   * Direction from the surface toward the light — the vector dotted with the
   * surface normal. Any finite non-zero vector is accepted and normalized by
   * the renderer. View-space axes: `+x` right, `+y` up, `+z` toward the viewer.
   */
  readonly direction: readonly [number, number, number];
  /** Linear RGB radiance, unitless, each channel within `renderImageLightColorRange`. */
  readonly color: readonly [number, number, number];
};

/**
 * A point light: three.js's `PointLight` with decay 2 and no cutoff, so it
 * lights a surface `d` scene units away by `color × intensity / d²`, the
 * squared distance held at 0.01 or more.
 *
 * @public
 */
export type RenderPointLight = {
  /** The light's kind. */
  readonly kind: 'point';
  /** Position in `lighting.space`, in the caller world's units. */
  readonly position: readonly [number, number, number];
  /** Linear RGB colour, each channel within `renderImageLightColorRange`. */
  readonly color: readonly [number, number, number];
  /** Candela, within `renderImagePositionalLightIntensityRange`. */
  readonly intensity: number;
};

/**
 * A spot light: a point light within a cone, three.js's `SpotLight`.
 *
 * @public
 */
export type RenderSpotLight = Omit<RenderPointLight, 'kind'> & {
  /** The light's kind. */
  readonly kind: 'spot';
  /** Direction the cone points, from the light; any finite non-zero vector. */
  readonly direction: readonly [number, number, number];
  /** Half angle of the cone in degrees, within `renderImageSpotAngleRange`. @default 60 */
  readonly angle?: number;
  /** Fraction of the cone, from its edge inward, over which light fades in, from 0 to 1. @default 0 */
  readonly penumbra?: number;
};

/**
 * One light of a rig.
 *
 * @public
 */
export type RenderLight = RenderDirectionalLight | RenderPointLight | RenderSpotLight;

/**
 * Camera-relative key light, placed like the Tau viewer's headlamp: offset to
 * the camera's right and up by multiples of the scene radius and aimed two
 * radii ahead of the camera. Its view-space direction is therefore
 * `[rightOffset, upOffset, 2]` whatever the scene's size, distance or
 * projection, and it ignores `lighting.space`.
 *
 * @public
 */
export type RenderHeadlamp = {
  /** White linear radiance within `renderImageLightColorRange`; 0 switches the headlamp off. @default 1.5 */
  readonly intensity?: number;
  /** Camera-right offset in scene radii, within `renderImageRigExtentRange`. @default 2 */
  readonly rightOffset?: number;
  /** Camera-up offset in scene radii, within `renderImageRigExtentRange`. @default 2 */
  readonly upOffset?: number;
};

/**
 * One card of an analytic environment: a flat, rounded rectangle on the
 * environment sphere, facing its centre, like a softbox seen from the subject.
 * It adds its radiance over the surround and over any card it overlaps. The
 * fields and their meaning are the Tau viewer's `ViewerEnvironmentCard`, so its
 * studio maps field for field.
 *
 * @public
 */
export type RenderEnvironmentCard = {
  /**
   * Direction of the card's centre in the environment's space (view space:
   * `+x` right, `+y` up, `+z` toward the viewer). Any non-zero vector whose
   * components are finite in single precision, however small or large; the
   * renderer normalizes it.
   */
  readonly direction: readonly [x: number, y: number, z: number];
  /**
   * Width and height in degrees, each within `renderImageEnvironmentCardSizeRange`,
   * measured on the plane tangent at the card's centre (gnomonic projection):
   * the half extents are `tan(size / 2)`.
   */
  readonly size: readonly [widthDegrees: number, heightDegrees: number];
  /**
   * Linear radiance the card adds, within `renderImageRadianceRange`. The
   * surround and overlapping cards saturate at 65,504, the half-float
   * maximum, before `intensity` applies.
   */
  readonly radiance: number;
  /**
   * Corner radius as a fraction of the smaller half extent, within
   * `renderImageEnvironmentCardRoundnessRange`: 0 is a sharp rectangle, 1 a stadium.
   *
   * @default 0
   */
  readonly roundness?: number;
  /**
   * Width of the soft edge in degrees, within `renderImageEnvironmentCardFeatherRange`,
   * measured inward from the outline on the card's tangent plane at its
   * centre's scale; 0 is a hard edge. Coverage falls as `1 − s(t)` with
   * `s(t) = t²(3 − 2t)`.
   *
   * @default 0
   */
  readonly featherDegrees?: number;
  /**
   * Turn about the card's direction in degrees, counter-clockwise as seen from
   * the subject. At 0 the card's height runs along the plane through its
   * direction and `+y`; a card straight above takes `−z` as its up, and one
   * straight below takes `+z`.
   *
   * @default 0
   */
  readonly rollDegrees?: number;
};

/**
 * Radiance of an analytic environment away from its cards, by elevation:
 * `horizon + (zenith − horizon) · s(y)` above the horizon and
 * `horizon + (nadir − horizon) · s(−y)` below it, where `y` is the direction's
 * up component and `s(t) = t²(3 − 2t)`. Each value is linear radiance within
 * `renderImageRadianceRange`.
 *
 * @public
 */
export type RenderEnvironmentSurround = {
  /** Radiance straight up. */
  readonly zenith: number;
  /** Radiance at the horizon. */
  readonly horizon: number;
  /** Radiance straight down. */
  readonly nadir: number;
};

/**
 * A named environment at an intensity.
 *
 * @public
 */
export type RenderEnvironmentPreset = {
  /**
   * `'room'` is Three.js's neutral `RoomEnvironment`. `'studio'` is the Tau
   * viewer's default environment, which is the room in this release; it
   * follows the viewer when the viewer's default changes.
   */
  readonly preset: 'studio' | 'room';
  /** Multiplier on environment radiance within `renderImageEnvironmentIntensityRange`. @default 1 */
  readonly intensity?: number;
  /** Space the environment is fixed in. `'view'` turns it with the camera, as the viewer's does. @default 'view' */
  readonly space?: 'view';
  /** A preset states its content: it takes no surround. */
  readonly surround?: never;
  /** A preset states its content: it takes no cards. */
  readonly cards?: never;
};

/**
 * An environment described as a radiance function of direction: a graded
 * surround plus additive cards, evaluated exactly as the Tau viewer's
 * `evaluateViewerStudioRadiance`. At least one of `surround` and `cards` is
 * required; an omitted surround is black. A renderer keeps the prefilter of
 * the last analytic environment it rendered and reuses it while the surround
 * and cards stay the same; a different environment replaces it, so
 * alternating two environments prefilters on every switch. `intensity` and
 * `space` never cause a prefilter. Radiance is grey.
 *
 * @public
 */
export type RenderAnalyticEnvironment = {
  /** Radiance away from the cards, graded by elevation. @default black */
  readonly surround?: RenderEnvironmentSurround;
  /** At most `renderImageMaxEnvironmentCards` cards. @default [] */
  readonly cards?: readonly RenderEnvironmentCard[];
  /** Multiplier on environment radiance within `renderImageEnvironmentIntensityRange`. @default 1 */
  readonly intensity?: number;
  /** Space the cards' directions are in. `'view'` turns the environment with the camera, as the viewer's does. @default 'view' */
  readonly space?: 'view';
  /** An analytic environment states its content: it takes no preset. */
  readonly preset?: never;
} & ({ readonly surround: RenderEnvironmentSurround } | { readonly cards: readonly RenderEnvironmentCard[] });

/**
 * An environment object, which states its content: a preset, or an analytic
 * environment. The environment supplies specular reflection and diffuse
 * irradiance, prefiltered as Three.js's PMREM.
 *
 * @public
 */
export type RenderEnvironment = RenderEnvironmentPreset | RenderAnalyticEnvironment;

/**
 * Explicit rig. Omitted fields inherit the studio values, except that a
 * `lights` array given without `headlamp` replaces the studio headlamp too.
 *
 * @public
 */
export type RenderLightingRig = {
  /**
   * Lights beside the headlamp: at most `renderImageMaxLights` directional
   * lights, the headlamp included, and `renderImageMaxPositionalLights` point
   * and spot lights. An empty array and no headlamp renders from the
   * environment alone.
   *
   * @default []
   */
  readonly lights?: readonly RenderLight[];
  /** Camera-relative key light. @default { intensity: 1.5, rightOffset: 2, upOffset: 2 } */
  readonly headlamp?: RenderHeadlamp;
  /**
   * Flat ambient multiplier on the diffuse color, from 0 to 4: an ambient
   * light's intensity divided by π. The default is the Tau viewer's
   * dark-scheme ambient, `0.1 × 1.15 / π`.
   *
   * @default 0.036605637
   */
  readonly ambient?: number;
  /**
   * `'studio'` is the Tau viewer's default environment, in this release
   * Three.js's neutral room; `'room'` is that room by name; `'none'` removes
   * environment light; an object names a preset at an intensity or describes
   * an analytic environment of a surround and cards.
   *
   * @default 'studio'
   */
  readonly environment?: 'studio' | 'room' | 'none' | RenderEnvironment;
  /**
   * Frame the directions and positions are authored in. `'world'` fixes the lights to the
   * request's caller world whatever camera is used, so views of one subject
   * stop being comparably lit.
   *
   * @default 'view'
   */
  readonly space?: 'view' | 'world';
  /** Linear multiplier applied before tone mapping, from 0.01 to 16. @default 1 */
  readonly exposure?: number;
};

/**
 * The `'studio'` preset name or an explicit rig.
 *
 * @public
 */
export type RenderLighting = 'studio' | RenderLightingRig;

/**
 * What counts as a light source. A material is one when it emits and the
 * peak channel of its emissive colour times its emissive strength reaches
 * `threshold`; its pixels glow where their mapped emission reaches it too.
 * Unlit materials never are. Light sources keep their emitted light under ambient
 * occlusion and are the only surfaces that `bloom` spreads. Defaults are the
 * Tau viewer's.
 *
 * @public
 */
export type RenderEmitters = {
  /** Light-source threshold on the peak emissive channel times strength, from 0 to 65504. @default 0.6 */
  readonly threshold?: number;
  /** Point and spot lights derived from light sources; `true` takes the defaults. @default off */
  readonly lights?: boolean | RenderEmitterLights;
};

/**
 * Lights derived from light sources, as the Tau viewer adds them: one per
 * source material at the area-weighted centroid of its visible triangles,
 * after the rig's own point and spot lights. A patch, whose mean normal is at
 * least `patchDirectionality` of its area, is an 88.2° spot of
 * `peak × area × gain` along that normal; a closed body is a point light of a
 * quarter of that. Defaults are the viewer's.
 *
 * @public
 */
export type RenderEmitterLights = {
  /** Multiplier on derived intensity, within `renderImageEmitterLightGainRange`. @default 30 */
  readonly gain?: number;
  /** Most derived lights, strongest first, from 0 to `renderImageMaxPositionalLights`. @default 4 */
  readonly maxLights?: number;
  /** Mean-normal fraction from which a source is a patch, from 0 to 1. @default 0.35 */
  readonly patchDirectionality?: number;
};

/**
 * Selective bloom: three.js `BloomNode` over the emission of light
 * sources alone, tone-mapped and screen-blended over the image and its
 * background, as the Tau viewer draws its glow. Over a transparent
 * background the halo carries its own coverage. It adds no pass while no
 * visible material is a light source. Defaults are the Tau viewer's.
 *
 * @public
 */
export type RenderBloom = {
  /** `BloomNode` strength, from 0 to 3. @default 0.8 */
  readonly strength?: number;
  /** `BloomNode` radius, from 0 to 1: how far the five blur levels' weights lean toward the widest. @default 0.4 */
  readonly radius?: number;
};

/**
 * The Tau viewer's grounded floor under the visible surfaces: a soft area
 * shadow, a contact seam, a floor light and ground occlusion, with an
 * optional pool of light from point and spot lights. Consecutive views with
 * one visible set share a bake, and the floor fades out as the camera nears its plane.
 * Defaults are the viewer's dark colour scheme. `ground: true` takes them all.
 *
 * @public
 */
export type RenderGround = {
  /** Shadow and seam colour; its alpha scales both. @default '#000000' */
  readonly color?: RenderColor;
  /** The soft shadow of an overhead area light. @default on */
  readonly shadow?: boolean | RenderGroundShadow;
  /** The seam where the part meets the floor. @default on */
  readonly contact?: boolean | RenderGroundContact;
  /** A glow on the floor around the footprint. @default on */
  readonly light?: boolean | RenderGroundLight;
  /** Darkening of the model's surfaces near the floor. @default on */
  readonly occlusion?: boolean | RenderGroundOcclusion;
  /** Light from point and spot lights pooled on the floor. @default off */
  readonly pool?: boolean | RenderGroundPool;
  /** Diagonals from the world origin's level within which a part stands on it, from 0 to 1. @default 0.002 */
  readonly grounded?: number;
  /** Diagonals above the origin's level up to which it stays the floor, from 0 to 10. @default 0.5 */
  readonly floating?: number;
  /** Degrees of camera elevation either side of the floor over which it fades, from 0.1 to 90. @default 4 */
  readonly horizonFade?: number;
};

/**
 * The ground's area shadow.
 *
 * @public
 */
export type RenderGroundShadow = {
  /** From 0 to 1. @default 0.9 */
  readonly opacity?: number;
  /** Exponent on the shadow's coverage, from 0.1 to 10; below 1 darkens the penumbra. @default 0.75 */
  readonly gamma?: number;
};

/**
 * The ground's contact seam.
 *
 * @public
 */
export type RenderGroundContact = {
  /** From 0 to 1. @default 0.95 */
  readonly opacity?: number;
};

/**
 * The ground's floor light: a Gaussian glow outside the footprint.
 *
 * @public
 */
export type RenderGroundLight = {
  /** Its alpha scales the opacity. @default '#E6EAF5' */
  readonly color?: RenderColor;
  /** From 0 to 1. @default 0.12 */
  readonly opacity?: number;
  /** Width in footprint half-diagonals, from 0.01 to 100. @default 1.8 */
  readonly falloff?: number;
  /** The width's floor in diagonals, from 0 to 10. @default 0.3 */
  readonly minFalloff?: number;
  /** Widths the floor reaches past the footprint, from 0 to 10. @default 3.3 */
  readonly extent?: number;
};

/**
 * The ground's occlusion of the model:
 * `1 − strength × exp(−height / falloff) × mix(upward, 1, downward)` on
 * indirect light; direct light keeps its strength, as the viewer's headlamp
 * does.
 *
 * @public
 */
export type RenderGroundOcclusion = {
  /** Occlusion at the floor for a downward face, from 0 to 1. @default 0.3 */
  readonly strength?: number;
  /** Falloff height in diagonals, from 0.001 to 10. @default 0.05 */
  readonly falloff?: number;
  /** The share an upward face takes, from 0 to 1. @default 0.45 */
  readonly upward?: number;
};

/**
 * The ground's pool of light: per channel,
 * `strength × (1 − exp(−exposure × irradiance))` from the first four point
 * and spot lights, the rig's then those derived from light sources.
 *
 * @public
 */
export type RenderGroundPool = {
  /** From 0 to 100. @default 0.25 */
  readonly exposure?: number;
  /** From 0 to 4. @default 0.35 */
  readonly strength?: number;
  /** Half side of its square in diagonals, from 0.01 to 10. @default 1.2 */
  readonly extent?: number;
};

/**
 * An sRGB colour: `#RRGGBB`, `#RRGGBBAA`, or normalized straight-alpha RGBA.
 *
 * @public
 */
export type RenderColor = readonly [number, number, number, number] | string;

/**
 * One colour stop of a {@link RenderGradient}.
 *
 * @public
 */
export type RenderGradientStop = {
  /** Position on the gradient line, from 0 to 1, at least the previous stop's. */
  readonly offset: number;
  /** Colour from this offset on. */
  readonly color: RenderColor;
};

/**
 * A linear gradient behind the whole image, as CSS `linear-gradient` draws
 * it and the Tau viewer draws its backdrop: stops blend in sRGB with
 * premultiplied alpha, and half an 8-bit step of fixed dither hides banding.
 *
 * @public
 */
export type RenderGradient = {
  /** The gradient's shape; only `'linear'`. */
  readonly kind: 'linear';
  /** Direction of the gradient line in degrees, as CSS measures it: 180 runs top to bottom. @default 180 */
  readonly angle?: number;
  /** Two to `renderImageMaxGradientStops` stops. */
  readonly stops: readonly [RenderGradientStop, RenderGradientStop, ...RenderGradientStop[]];
};

/**
 * Screen-space ambient occlusion for contact shadows in opaque geometry: the
 * three.js GTAO estimator with an edge-aware denoise, configured like the Tau
 * viewer by default. Enabled by default; use intensity 0 to skip its render
 * passes.
 *
 * @public
 */
export type RenderAmbientOcclusion = {
  /** Sampling radius in output pixels, from 1 to 128. @default max(1% of image diagonal, 4) */
  readonly radiusPixels?: number;
  /** Visibility exponent, from 0 to 8; 0 skips the AO passes. @default 0.75 */
  readonly intensity?: number;
  /** GTAO distance falloff, from 0.01 to 1; lower values weight distant horizon samples more. @default 0.5 */
  readonly distanceFalloff?: number;
  /**
   * Where a horizon sample stops counting, by its 3D distance from the pixel,
   * as a multiple of the world-space sampling radius, from 0.1 to 100. Samples
   * fade toward the tangent-plane horizon instead of being cut off at a depth
   * slab (XeGTAO's smooth falloff). The Tau viewer's `falloffEndRatio`.
   *
   * @default 22
   */
  readonly falloffEndRatio?: number;
  /**
   * Fraction of the falloff end over which a sample's weight falls linearly
   * from 1 to 0, from 0.01 to 1: weight 1 up to `(1 - falloffRange) ×
   * falloffEndRatio` radii.
   *
   * @default 0.8
   */
  readonly falloffRange?: number;
  /**
   * Plane-distance tolerance of the denoise and upsample filters as a
   * fraction of the world-space sampling radius, from 0.01 to 10. Neighbours
   * further than this from the centre's tangent plane do not contribute.
   *
   * @default 0.1
   */
  readonly denoiseDepthTolerance?: number;
  /**
   * Horizon samples per pixel, an integer from 1 to 64, split as three.js
   * `GTAONode` splits them: 3 slices below 30 samples and 5 from 30, each
   * marching `ceil(samples / slices)` steps.
   *
   * @default 16
   */
  readonly samples?: number;
  /**
   * Resolution of the estimate and denoise passes as a fraction of the output
   * size, from 0.25 to 1, rounded per axis; the result is upsampled with depth
   * and normal guidance.
   *
   * @default 0.5
   */
  readonly resolutionScale?: number;
};

/**
 * A three-component vector in the request's caller-world coordinates. Those
 * are glTF world coordinates when `world` is omitted.
 *
 * @public
 */
export type RenderVector3 = readonly [x: number, y: number, z: number];

/** A signed caller-world axis. @public */
export type RenderWorldAxis = '+x' | '-x' | '+y' | '-y' | '+z' | '-z';

/**
 * Caller-world orbit angles in degrees — the polar form of a camera
 * {@link RenderVector3} direction, converted by
 * {@link directionFromOrbit} and {@link orbitFromDirection}.
 *
 * @public
 */
export type RenderOrbit = {
  /** Angle above the caller-world horizontal plane, from -90 to 90. */
  readonly elevation: number;
  /** Angle in that plane, from `world.forward` toward the caller's right. */
  readonly azimuth: number;
};

/**
 * Coordinate system of request-space values and rendered presentation.
 * Submitted GLB bytes always remain glTF: right-handed, +Y up, +Z forward,
 * and metres. Omitted fields use those glTF defaults.
 *
 * @public
 */
export type RenderWorld = {
  /**
   * Caller-world up axis. Supplied together with `forward` or not at all:
   * the defaults apply only when both are omitted.
   *
   * @default '+y'
   */
  readonly up?: RenderWorldAxis;
  /**
   * Caller-world forward axis. Supplied together with `up` or not at all:
   * the defaults apply only when both are omitted.
   *
   * @default '+z'
   */
  readonly forward?: RenderWorldAxis;
  /** Length unit of caller-world spatial values. @default 'meter' */
  readonly unit?: 'meter' | 'millimeter';
};

/** One source glTF primitive instance. @public */
export type RenderPrimitiveReference = {
  /** Source node index, which disambiguates shared mesh instances. */
  readonly nodeIndex: number;
  /** Source mesh index referenced by the node. */
  readonly meshIndex: number;
  /** Source primitive index within the mesh. */
  readonly primitiveIndex: number;
};

/** One world-space retained-half-space plane. @public */
export type RenderSectionPlane = {
  /** A point on the plane in caller-world coordinates. */
  readonly point: RenderVector3;
  /** Non-zero normal pointing into the retained half-space. */
  readonly normal: RenderVector3;
};

/** One or more section planes and the geometry classes they clip. @public */
export type RenderSections = {
  /** One to {@link renderImageMaxSections} simultaneous retained half-spaces. */
  readonly planes: readonly [RenderSectionPlane, ...RenderSectionPlane[]];
  /** Clip triangle surfaces and draw their caps. @default true */
  readonly clipSurfaces?: boolean;
  /** Clip authored line primitives. @default true */
  readonly clipLines?: boolean;
};

type RenderPerspectiveProjection = {
  /** Rectilinear perspective projection. */
  readonly kind: 'perspective';
  /** Vertical field of view in degrees, from 1 to 179. @default 45 */
  readonly verticalFieldOfView?: number;
  /** Unitless magnification, from 0.01 to 100. @default 1 */
  readonly zoom?: number;
};

type RenderFitProjection =
  | Omit<RenderPerspectiveProjection, 'zoom'>
  | {
      /** Orthographic projection fitted to referenced subject geometry. */
      readonly kind: 'orthographic';
    };

type RenderFixedProjection =
  | RenderPerspectiveProjection
  | {
      /** Orthographic projection with an explicit visible vertical span. */
      readonly kind: 'orthographic';
      /** Visible vertical span in caller-world units before `zoom` is applied. */
      readonly verticalSpan: number;
      /** Unitless magnification, from 0.01 to 100. @default 1 */
      readonly zoom?: number;
    };

/**
 * Camera framing for one image.
 *
 * Fitted framing orients a camera toward referenced subject geometry and
 * solves its optical target, distance, and clipping. Fixed framing preserves
 * the supplied pose and projection exactly; annotations never reframe it.
 *
 * @public
 */
export type RenderCamera =
  | {
      /** Let nanoraster frame referenced subject geometry. */
      readonly framing: 'fit';
      /** Direction from the subject toward the camera; fit may translate the optical axis. Magnitude is ignored. @default [0.6123724357, 0.5, 0.6123724357] */
      readonly direction?: RenderVector3;
      /** Camera screen-up direction. Magnitude is ignored. An up collinear with `direction` names no roll, so screen-up resolves to `world.forward`, or to `world.up` for a `direction` along `world.forward`. @default [0, 1, 0] */
      readonly up?: RenderVector3;
      /** Minimum empty fraction around contained fitted geometry, from 0 to 0.5. Aspect, front clearance, or annotations may add whitespace. @default 0.1 */
      readonly margin?: number;
      /** Fitted perspective or orthographic projection. @default perspective with a 45° vertical field of view */
      readonly projection?: RenderFitProjection;
    }
  | {
      /** Preserve an explicit camera pose and projection. */
      readonly framing: 'fixed';
      /** Camera position in caller-world coordinates. */
      readonly position: RenderVector3;
      /** Point the camera looks at in caller-world coordinates. */
      readonly target: RenderVector3;
      /** Camera screen-up direction. Magnitude is ignored. An up collinear with the view direction names no roll, so screen-up resolves to `world.forward`, or to `world.up` for a view along `world.forward`. */
      readonly up: RenderVector3;
      /** Perspective or orthographic projection. @default perspective with a 45° vertical field of view and zoom 1 */
      readonly projection?: RenderFixedProjection;
      /** Explicit positive clip distances in caller-world units. Unused range outside referenced subject geometry is tightened to preserve depth precision. Once referenced geometry reaches the camera plane (a camera inside the subject), `near` is used as given, so pass it to keep triangles that cross that plane. */
      readonly clipping?: {
        readonly near: number;
        readonly far: number;
      };
    };

type RenderImageSharedOptions = {
  /**
   * Required output format. `jpg` is an alias for `jpeg`. `'raw'` skips the
   * encoder and returns the frame itself: straight-alpha, sRGB-encoded RGBA8,
   * exactly `width * height * 4` bytes, row-major with the top row first, four
   * bytes per pixel and no padding, owned by the caller.
   */
  readonly format: 'png' | 'webp' | 'jpeg' | 'jpg' | 'raw';
  /** Output width in pixels, inclusive range 16–8192. @default 768 */
  readonly width?: number;
  /** Output height in pixels, inclusive range 16–8192. @default 432 */
  readonly height?: number;
  /**
   * Encoder quality from 0 to 1. For WebP, 1 is lossless and anything lower
   * encodes lossy, following Chrome's canvas `toBlob` semantics. PNG and raw
   * ignore quality.
   *
   * @default 0.92 (jpeg), 1 (webp)
   */
  readonly quality?: number;
  /** Caller coordinate system for spatial request values and presentation. @default glTF world */
  readonly world?: RenderWorld;
  /** Edge line width in output pixels, from 0.25 to 16. @default 3 */
  readonly lineWidth?: number;
  /** Draw triangle primitives. @default true */
  readonly surfaces?: boolean;
  /** Draw authored line primitives. @default true */
  readonly lines?: boolean;
  /**
   * Exact source primitive instances to render. Omit for all; an empty array renders none.
   * @default all
   */
  readonly visiblePrimitives?: readonly RenderPrimitiveReference[];
  /**
   * World-space section planes. Omit to disable sections.
   * @default disabled
   */
  readonly sections?: RenderSections;
  /**
   * Transparent by default; otherwise a colour or a gradient. An opaque one
   * lies behind the surfaces in linear light before anti-aliasing and the
   * edges, as the Tau viewer draws its backdrop; a translucent one takes the
   * image blended onto it in sRGB, as a browser shows a transparent image.
   * @default transparent
   */
  readonly background?: RenderColor | RenderGradient;
  /** Replace every authored line colour. @default authored colours */
  readonly lineColor?: RenderColor;
  /** Draw the bottom-right camera-aware XYZ indicator and front-on depth marker. @default false */
  readonly axes?: boolean;
  /**
   * Draw a bottom-left physical scale bar. Perspective labels identify the
   * subject-center measurement plane with `@ center`; orthographic scale is
   * depth-invariant.
   *
   * @default false
   */
  readonly scaleBar?: boolean;
  /**
   * Studio preset by default; a supplied rig replaces the direct lights and
   * inherits the other studio values. Determinism is unchanged: a fixed rig
   * gives fixed pixels.
   *
   * @default 'studio'
   */
  readonly lighting?: RenderLighting;
  /** Opaque-surface contact shadows. Use intensity 0 to disable. @default enabled */
  readonly ao?: RenderAmbientOcclusion;
  /** Light-source threshold, shared by AO and bloom. @default threshold 0.6 */
  readonly emitters?: RenderEmitters;
  /** Glow around light sources: `true` for the Tau viewer's values, or overrides. @default off */
  readonly bloom?: boolean | RenderBloom;
  /** The Tau viewer's floor under the model: `true` for its dark scheme, or overrides. @default off */
  readonly ground?: boolean | RenderGround;
  /**
   * Display transform from scene radiance to output colour, matching the three.js
   * operators: `'neutral'` (Khronos PBR Neutral), `'aces'` (ACES
   * Filmic), `'linear'` (exposure, then clamp) or `'none'` (radiance as it
   * is; like three's `NoToneMapping` it ignores `lighting.exposure`).
   *
   * @default 'neutral'
   */
  readonly toneMapping?: 'neutral' | 'aces' | 'linear' | 'none';
};

/** The singular camera plus the top-left label, whose presence is its switch. */
type RenderCameraOptions = {
  /** Screen-upright text drawn top-left; 1–64 supported Unicode code points. Omit it to draw no label. */
  readonly label?: string;
  /** Camera framing. Omit it for the default fitted three-quarter view. */
  readonly camera?: RenderCamera;
};

/**
 * Options for one rendered image.
 *
 * @public
 */
export type RenderImageOptions = RenderImageSharedOptions & RenderCameraOptions;

/**
 * One identified camera in a multi-image request: camera identity plus
 * optional per-view output overrides. An override defaults to the shared
 * call-level value, so one plan call can render a whole resolution or format
 * ladder of the same subject.
 *
 * @public
 */
export type RenderImageView<Id extends string = string> = {
  /** Unique result and filename identity matching `[A-Za-z0-9][A-Za-z0-9_-]{0,63}`. */
  readonly id: Id;
  /**
   * Exact source primitive instances to draw and fit for this view. Omit to
   * inherit the shared selection. An empty array has no fitted bounds and
   * requires a fixed camera. Per-view selection with sections is unsupported.
   */
  readonly visiblePrimitives?: readonly RenderPrimitiveReference[];
  /** Screen-upright caller-authored text rendered verbatim. Its presence draws this view's label. */
  readonly label?: string;
  /** Camera framing. Omit it for the default fitted three-quarter view. */
  readonly camera?: RenderCamera;
  /** Output width override for this view, inclusive range 16–8192. @default the shared `width` */
  readonly width?: number;
  /** Output height override for this view, inclusive range 16–8192. @default the shared `height` */
  readonly height?: number;
  /** Output format override for this view, `'raw'` included. @default the shared `format` */
  readonly format?: 'png' | 'webp' | 'jpeg' | 'jpg' | 'raw';
  /** Encoder quality override for this view with the shared semantics (WebP: 1 is lossless, below 1 is lossy). @default the shared `quality` */
  readonly quality?: number;
};

/**
 * Shared settings plus an ordered collection of camera views.
 *
 * @public
 */
export type RenderImagesOptions<Views extends readonly RenderImageView[] = readonly RenderImageView[]> =
  RenderImageSharedOptions & {
    /**
     * Attach stage timings and resource counters to the result as a `timings`
     * property. Rendering is unchanged.
     *
     * @default false
     */
    readonly timings?: boolean;
    /** Non-empty ordered view tuple with unique IDs. */
    readonly views: Views;
  };

/**
 * One identified rendered file.
 *
 * @public
 */
export type RenderedImage<Id extends string = string, Format extends ImageFormat = ImageFormat> = {
  /** Stable identity copied from the corresponding input view. */
  readonly id: Id;
  /** Owned output file for this view. */
  readonly file: RenderedImageFile<Format>;
};

type ViewOutputFormat<View, SharedFormat extends ImageFormat> = View extends {
  readonly format: infer Format extends ImageFormat;
}
  ? Format
  : SharedFormat;

/**
 * Result tuple whose IDs and order follow the input view tuple. Each entry's
 * MIME type follows its view's `format` override, falling back to the shared
 * format.
 *
 * @public
 */
export type RenderedImages<
  Views extends readonly RenderImageView[],
  SharedFormat extends ImageFormat = ImageFormat,
> = {
  readonly [Index in keyof Views]: Views[Index] extends RenderImageView<infer Id>
    ? RenderedImage<Id, ViewOutputFormat<Views[Index], SharedFormat>>
    : never;
};

/**
 * Result of one plan call: the ordered tuple, plus the parsed timings when
 * the options literal set `timings: true`. This is what
 * `renderImages`/`Renderer.renderImages` resolve to, so consumers can name
 * their own return types.
 *
 * @public
 */
export type RenderedImagesResult<Options extends RenderImagesOptions> = RenderedImages<
  Options['views'],
  Options['format']
> &
  (Options extends { readonly timings: true } ? { readonly timings: RenderTimings } : unknown);

/**
 * Stage timings for one rendered view within a timed plan call.
 *
 * @public
 */
export type RenderViewTimings = {
  /** Identity copied from the corresponding input view. */
  readonly id: string;
  /** Milliseconds. GPU render, resolve, and pixel readback for this view. */
  readonly render: number;
  /** Milliseconds. Annotation stamping (zero when no annotations were requested). */
  readonly overlay: number;
  /** Milliseconds. Image encoding in the requested format. */
  readonly encode: number;
};

/**
 * How one section plane capped one source primitive it cuts. Sources the
 * plane does not reach are omitted. An uncertified source is never an error.
 *
 * @public
 */
export type RenderSectionSourceTimings = {
  /** Index into `sections.planes`. */
  readonly plane: number;
  /** Source node index of the cut primitive instance. */
  readonly nodeIndex: number;
  /** Source mesh index referenced by the node. */
  readonly meshIndex: number;
  /** Source primitive index within the mesh. */
  readonly primitiveIndex: number;
  /**
   * `true` when the source certified as closed, consistently oriented
   * manifold shells and was capped exactly; `false` when it was sliced
   * directly, filling its closed loops and outlining its open chains.
   */
  readonly certified: boolean;
  /** Closed cut loops on this plane, each filled with the striped cap. */
  readonly closedLoops: number;
  /** Open or branched cut chains on this plane, outlined and left unfilled. */
  readonly openChains: number;
};

/**
 * Stage timings for one timed plan call. The fields map onto the render
 * pipeline's stages and reports the resources acquired by this call.
 *
 * @public
 */
export type RenderTimings = {
  /** Milliseconds. GLB parse, validation, and world-bounds computation. */
  readonly parse: number;
  /** Milliseconds. Renderer acquisition plus all presentation and upload work. */
  readonly setup: number;
  /** Milliseconds. Visibility resolution, section-cap construction, and cap upload. */
  readonly capBuild: number;
  /** Milliseconds. Source triangle and authored-line upload. */
  readonly upload: number;
  /** Largest readback allocation required by one view, in bytes. */
  readonly peakReadbackBytes: number;
  /** GLB parses performed by this call. */
  readonly glbParses: number;
  /** Adapter/device acquisitions performed by this call. */
  readonly adapterDeviceRequests: number;
  /** Pipeline sets created by this call. */
  readonly pipelineSets: number;
  /** Shared presentation plans built by this call. */
  readonly presentationBuilds: number;
  /** Source scenes uploaded by this call. */
  readonly sceneUploads: number;
  /** Render targets allocated by this call. */
  readonly targetAllocations: number;
  /** Per-view render/overlay/encode timings in plan order. */
  readonly views: readonly RenderViewTimings[];
  /** Section outcome per plane and cut source, in plane then source order. Empty without sections. */
  readonly sections: readonly RenderSectionSourceTimings[];
};

type NoExtraKeys<Value, Shape> = Value & Record<Exclude<keyof Value, keyof Shape>, never>;

type StrictItems<Items extends readonly Shape[], Shape> = {
  readonly [Index in keyof Items]: Items[Index] extends Shape ? NoExtraKeys<Items[Index], Shape> : never;
};

type StrictEnvironment<Environment> = Environment extends { readonly preset: unknown }
  ? NoExtraKeys<Environment, RenderEnvironmentPreset>
  : Environment extends RenderAnalyticEnvironment
    ? NoExtraKeys<Environment, RenderAnalyticEnvironment> & {
        readonly surround?: NoExtraKeys<Environment['surround'], RenderEnvironmentSurround>;
        readonly cards?: Environment['cards'] extends readonly RenderEnvironmentCard[]
          ? StrictItems<Environment['cards'], RenderEnvironmentCard>
          : Environment['cards'];
      }
    : Environment;

type StrictLight<Light> = Light extends { readonly kind: 'point' }
  ? NoExtraKeys<Light, RenderPointLight>
  : Light extends { readonly kind: 'spot' }
    ? NoExtraKeys<Light, RenderSpotLight>
    : NoExtraKeys<Light, RenderDirectionalLight>;

/** A generic parameter, so the mapping keeps the array's shape. */
type StrictLights<Lights extends readonly unknown[]> = {
  readonly [Index in keyof Lights]: StrictLight<Lights[Index]>;
};

type StrictEmitters<Emitters> = Emitters extends RenderEmitters
  ? NoExtraKeys<Emitters, RenderEmitters> & {
      readonly lights?: Emitters['lights'] extends RenderEmitterLights
        ? NoExtraKeys<Emitters['lights'], RenderEmitterLights>
        : Emitters['lights'];
    }
  : Emitters;

type StrictPart<Value, Part> = Value extends Part ? NoExtraKeys<Value, Part> : Value;

type StrictGround<Ground> = Ground extends RenderGround
  ? NoExtraKeys<Ground, RenderGround> & {
      readonly shadow?: StrictPart<Ground['shadow'], RenderGroundShadow>;
      readonly contact?: StrictPart<Ground['contact'], RenderGroundContact>;
      readonly light?: StrictPart<Ground['light'], RenderGroundLight>;
      readonly occlusion?: StrictPart<Ground['occlusion'], RenderGroundOcclusion>;
      readonly pool?: StrictPart<Ground['pool'], RenderGroundPool>;
    }
  : Ground;

type StrictLighting<Lighting> = Lighting extends RenderLightingRig
  ? NoExtraKeys<Lighting, RenderLightingRig> & {
      readonly lights?: Lighting['lights'] extends readonly RenderLight[]
        ? StrictLights<Lighting['lights']>
        : Lighting['lights'];
      readonly headlamp?: NoExtraKeys<Lighting['headlamp'], RenderHeadlamp>;
      readonly environment?: StrictEnvironment<Lighting['environment']>;
    }
  : Lighting;

type StrictVisiblePrimitives<Primitives> = Primitives extends readonly RenderPrimitiveReference[]
  ? StrictItems<Primitives, RenderPrimitiveReference>
  : Primitives;

type StrictWorld<World> = World extends RenderWorld ? NoExtraKeys<World, RenderWorld> : World;

type StrictSectionPlane<Plane> = Plane extends RenderSectionPlane
  ? NoExtraKeys<Plane, RenderSectionPlane>
  : never;

type StrictSectionPlanes<Planes extends readonly RenderSectionPlane[]> = number extends Planes['length']
  ? readonly StrictSectionPlane<Planes[number]>[]
  : Planes extends readonly [
        infer First extends RenderSectionPlane,
        ...infer Rest extends readonly RenderSectionPlane[],
      ]
    ? readonly [StrictSectionPlane<First>, ...StrictSectionPlanes<Rest>]
    : readonly [];

type StrictSections<Sections> = Sections extends RenderSections
  ? NoExtraKeys<Sections, RenderSections> & {
      readonly planes: StrictSectionPlanes<Sections['planes']>;
    }
  : Sections;

type StrictProjection<Projection> = Projection extends { readonly kind: 'perspective' }
  ? NoExtraKeys<Projection, RenderPerspectiveProjection>
  : Projection extends { readonly kind: 'orthographic'; readonly verticalSpan: number }
    ? NoExtraKeys<Projection, Extract<RenderFixedProjection, { readonly kind: 'orthographic' }>>
    : Projection extends { readonly kind: 'orthographic' }
      ? NoExtraKeys<Projection, Extract<RenderFitProjection, { readonly kind: 'orthographic' }>>
      : Projection;

type StrictCamera<Camera> = Camera extends { readonly framing: 'fit' }
  ? NoExtraKeys<Camera, Extract<RenderCamera, { readonly framing: 'fit' }>> & {
      readonly projection?: StrictProjection<Camera extends { readonly projection?: infer P } ? P : never>;
    }
  : Camera extends { readonly framing: 'fixed' }
    ? NoExtraKeys<Camera, Extract<RenderCamera, { readonly framing: 'fixed' }>> & {
        readonly projection?: StrictProjection<Camera extends { readonly projection?: infer P } ? P : never>;
        readonly clipping?: NoExtraKeys<
          Camera extends { readonly clipping?: infer C } ? C : never,
          { readonly near: number; readonly far: number }
        >;
      }
    : Camera;

type StrictViews<Views extends readonly RenderImageView[]> = Views['length'] extends 0
  ? never
  : {
      readonly [Index in keyof Views]: Views[Index] extends RenderImageView
        ? NoExtraKeys<Views[Index], RenderImageView> & {
            readonly visiblePrimitives?: StrictVisiblePrimitives<
              Views[Index] extends { readonly visiblePrimitives?: infer Primitives } ? Primitives : never
            >;
            readonly camera?: StrictCamera<
              Views[Index] extends { readonly camera?: infer Camera } ? Camera : never
            >;
          }
        : never;
    };

/**
 * The exact form `renderImages` accepts: {@link RenderImagesOptions} plus
 * compile-time rejection of extra keys, empty view tuples, and misplaced
 * per-view settings. Name it when wrapping the plan call in your own generic
 * function.
 *
 * @public
 */
export type StrictRenderImagesOptions<Options extends RenderImagesOptions> = NoExtraKeys<
  Options,
  RenderImagesOptions
> & {
  readonly views: StrictViews<Options['views']>;
  readonly lighting?: StrictLighting<Options['lighting']>;
  readonly ao?: NoExtraKeys<Options['ao'], RenderAmbientOcclusion>;
  readonly emitters?: StrictEmitters<Options['emitters']>;
  readonly bloom?: Options['bloom'] extends RenderBloom
    ? NoExtraKeys<Options['bloom'], RenderBloom>
    : Options['bloom'];
  readonly ground?: StrictGround<Options['ground']>;
  readonly background?: Options['background'] extends RenderGradient
    ? NoExtraKeys<Options['background'], RenderGradient> & {
        readonly stops: StrictItems<Options['background']['stops'], RenderGradientStop>;
      }
    : Options['background'];
  readonly visiblePrimitives?: StrictVisiblePrimitives<Options['visiblePrimitives']>;
  readonly sections?: StrictSections<Options['sections']>;
  readonly world?: StrictWorld<Options['world']>;
};

const singularKeys = new Set([
  'format',
  'width',
  'height',
  'quality',
  'world',
  'camera',
  'lineWidth',
  'surfaces',
  'lines',
  'visiblePrimitives',
  'sections',
  'background',
  'lineColor',
  'label',
  'axes',
  'scaleBar',
  'lighting',
  'ao',
  'toneMapping',
  'emitters',
  'bloom',
  'ground',
]);

const pluralKeys = new Set([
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
  'toneMapping',
  'emitters',
  'bloom',
  'ground',
  'timings',
  'views',
]);

const viewKeys = new Set([
  'id',
  'visiblePrimitives',
  'label',
  'camera',
  'width',
  'height',
  'format',
  'quality',
]);

const fitCameraKeys = new Set(['framing', 'direction', 'up', 'margin', 'projection']);

const fixedCameraKeys = new Set(['framing', 'position', 'target', 'up', 'projection', 'clipping']);

const fitPerspectiveProjectionKeys = new Set(['kind', 'verticalFieldOfView']);

const fitOrthographicProjectionKeys = new Set(['kind']);

const fixedPerspectiveProjectionKeys = new Set(['kind', 'verticalFieldOfView', 'zoom']);

const fixedOrthographicProjectionKeys = new Set(['kind', 'verticalSpan', 'zoom']);

const clippingKeys = new Set(['near', 'far']);

const lightingKeys = new Set(['lights', 'headlamp', 'ambient', 'environment', 'space', 'exposure']);

const headlampKeys = new Set(['intensity', 'rightOffset', 'upOffset']);

const environmentKeys = new Set(['preset', 'surround', 'cards', 'intensity', 'space']);

const environmentSurroundKeys = new Set(['zenith', 'horizon', 'nadir']);

const environmentCardKeys = new Set([
  'direction',
  'size',
  'radiance',
  'roundness',
  'featherDegrees',
  'rollDegrees',
]);

const emittersKeys = new Set(['threshold', 'lights']);

const emitterLightsKeys = new Set(['gain', 'maxLights', 'patchDirectionality']);

const bloomKeys = new Set(['strength', 'radius']);

const gradientKeys = new Set(['kind', 'angle', 'stops']);

/** Each ground part's keys and inclusive bounds, as render-core admits them. */
const groundParts: Readonly<Record<string, Readonly<Record<string, readonly [number, number] | undefined>>>> =
  {
    shadow: { opacity: [0, 1], gamma: [0.1, 10] },
    contact: { opacity: [0, 1] },
    light: { color: undefined, opacity: [0, 1], falloff: [0.01, 100], minFalloff: [0, 10], extent: [0, 10] },
    occlusion: { strength: [0, 1], falloff: [0.001, 10], upward: [0, 1] },
    pool: { exposure: [0, 100], strength: [0, 4], extent: [0.01, 10] },
  };

const groundRanges = { grounded: [0, 1], floating: [0, 10], horizonFade: [0.1, 90] } as const;

const groundKeys = new Set(['color', ...Object.keys(groundParts), ...Object.keys(groundRanges)]);

const gradientStopKeys = new Set(['offset', 'color']);

const aoKeys = new Set([
  'radiusPixels',
  'intensity',
  'distanceFalloff',
  'falloffEndRatio',
  'falloffRange',
  'denoiseDepthTolerance',
  'samples',
  'resolutionScale',
]);

const lightKeys = {
  directional: new Set(['kind', 'direction', 'color']),
  point: new Set(['kind', 'position', 'color', 'intensity']),
  spot: new Set(['kind', 'position', 'direction', 'color', 'intensity', 'angle', 'penumbra']),
} as const;

const primitiveRefKeys = new Set(['nodeIndex', 'meshIndex', 'primitiveIndex']);

const sectionsKeys = new Set(['planes', 'clipSurfaces', 'clipLines']);

const sectionPlaneKeys = new Set(['point', 'normal']);

const worldKeys = new Set(['up', 'forward', 'unit']);

const orbitKeys = new Set(['azimuth', 'elevation']);

const worldAxes: readonly RenderWorldAxis[] = ['+x', '-x', '+y', '-y', '+z', '-z'];

/** Inclusive bounds for `emitters.threshold`, the peak emissive channel times strength. @public */
export const renderImageEmitterThresholdRange = [0, 65504] as const;

/** Most stops a background gradient takes. @public */
export const renderImageMaxGradientStops = 8;

/** Inclusive bounds for `bloom.strength`. @public */
export const renderImageBloomStrengthRange = [0, 3] as const;

/** Inclusive bounds for `bloom.radius`. @public */
export const renderImageBloomRadiusRange = [0, 1] as const;

/** Inclusive pixel bounds for image width and height. @public */
export const renderImageDimensionRange = [16, 8192] as const;

/** Inclusive encoder-quality bounds. @public */
export const renderImageQualityRange = [0, 1] as const;

/** Inclusive minimum fitted-margin bounds. @public */
export const renderImageMarginRange = [0, 0.5] as const;

/** Inclusive vertical field-of-view bounds in degrees. @public */
export const renderImageVerticalFieldOfViewRange = [1, 179] as const;

/** Inclusive camera magnification bounds. @public */
export const renderImageZoomRange = [0.01, 100] as const;

/** Inclusive edge line-width bounds in output pixels. @public */
export const renderImageLineWidthRange = [0.25, 16] as const;

/** Most simultaneous section planes one request may carry. @public */
export const renderImageMaxSections = 8;

/** Most directional lights one rig may carry, the headlamp included. @public */
export const renderImageMaxLights = 8;

/** Most point and spot lights one view draws, the rig's and derived ones together. @public */
export const renderImageMaxPositionalLights = 4;

/** Inclusive bounds for a point or spot light's intensity, in candela. @public */
export const renderImagePositionalLightIntensityRange = [0, 1e9] as const;

/** Inclusive bounds for a spot light's half angle, in degrees. @public */
export const renderImageSpotAngleRange = [1, 90] as const;

/** Inclusive bounds for `emitters.lights.gain`. @public */
export const renderImageEmitterLightGainRange = [0, 1000] as const;

/** Most cards one analytic environment may carry. @public */
export const renderImageMaxEnvironmentCards = 16;

/** Inclusive bounds, in scene radii, for headlamp offsets. @public */
export const renderImageRigExtentRange = [-64, 64] as const;

/** Inclusive bounds for linear radiance: environment card radiance and surround values. @public */
export const renderImageRadianceRange = [0, 4096] as const;

/** Inclusive bounds, in degrees, for an environment card's width and height. @public */
export const renderImageEnvironmentCardSizeRange = [0.1, 170] as const;

/** Inclusive bounds, in degrees, for an environment card's feather. @public */
export const renderImageEnvironmentCardFeatherRange = [0, 45] as const;

/** Inclusive bounds for an environment card's roundness. @public */
export const renderImageEnvironmentCardRoundnessRange = [0, 1] as const;

/** Inclusive bounds for the environment radiance multiplier. @public */
export const renderImageEnvironmentIntensityRange = [0, 16] as const;

/** Inclusive per-channel bounds for light radiance. @public */
export const renderImageLightColorRange = [0, 32] as const;

/** Inclusive bounds for the flat ambient multiplier. @public */
export const renderImageAmbientRange = [0, 4] as const;

/** Inclusive bounds for the pre-tone-map exposure multiplier. @public */
export const renderImageExposureRange = [0.01, 16] as const;

/** Minimum dimension when an annotation is enabled. @public */
export const renderImageAnnotatedMinDimension = 192;

/** Maximum label length in Unicode code points. @public */
export const renderImageLabelMaxLength = 64;

/** Supported label characters. @public */
export const renderImageLabelPattern = /^[\u0020-\u007E\u00B5\u2014\u2212]+$/u;

/** Stable view-identifier syntax. @public */
export const renderImageViewIdPattern = /^[\dA-Za-z][\w-]{0,63}$/u;

/** Hex clear-color syntax. @public */
export const renderImageBackgroundPattern = /^#[\dA-Fa-f]{6}(?:[\dA-Fa-f]{2})?$/u;

const viewIdDescription = '[A-Za-z0-9][A-Za-z0-9_-]{0,63}';
const minimumLightDirectionLength = 1e-6;
const minimumCameraVectorLength = 1e-6;
const legacyCameraKeys = new Set(['phi', 'theta', 'up', 'projection', 'margin']);

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const isUnknownArray = (value: unknown): value is unknown[] => Array.isArray(value);

const assertKnownKeys = (
  value: Record<string, unknown>,
  allowed: ReadonlySet<string>,
  name: string,
): void => {
  const unknown = Object.keys(value).find((key) => !allowed.has(key));
  if (unknown !== undefined) {
    throw new TypeError(`${name} contains unknown property ${JSON.stringify(unknown)}`);
  }
};

const assertNoLegacyCameraKeys = (value: Record<string, unknown>, name: string): void => {
  const removed = Object.keys(value).find((key) => legacyCameraKeys.has(key));
  if (removed !== undefined) {
    throw new TypeError(
      `${name}.${removed} was removed; use ${name}.camera with framing, Cartesian vectors, and a nested projection`,
    );
  }
};

type AssertFinite = (value: unknown, name: string) => asserts value is number;

const assertFinite: AssertFinite = (value, name) => {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    throw new TypeError(`${name} must be a finite number`);
  }
};

const assertOptionalBoolean = (value: unknown, name: string): void => {
  if (value !== undefined && typeof value !== 'boolean') {
    throw new TypeError(`${name} must be a boolean`);
  }
};

type AssertLabel = (value: unknown, name: string) => asserts value is string;

const assertLabel: AssertLabel = (value, name) => {
  if (typeof value !== 'string' || value.trim().length === 0) {
    throw new TypeError(`${name} must be a non-empty string`);
  }
  const characters = Array.from(value);
  if (characters.length > renderImageLabelMaxLength) {
    throw new TypeError(`${name} must contain at most ${renderImageLabelMaxLength} characters`);
  }
  const unsupported = characters.find((character) => !renderImageLabelPattern.test(character));
  if (unsupported !== undefined) {
    throw new TypeError(`${name} contains unsupported character ${JSON.stringify(unsupported)}`);
  }
};

const assertRange = (
  value: unknown,
  name: string,
  bounds: readonly [minimum: number, maximum: number],
): void => {
  const [minimum, maximum] = bounds;
  assertFinite(value, name);
  if (value < minimum || value > maximum) {
    throw new TypeError(`${name} must be between ${minimum} and ${maximum}`);
  }
};

/** Checks the field `name` ends with, when `record` has it, against `bounds`. */
const assertOptionalRange = (
  record: Record<string, unknown>,
  name: string,
  bounds: readonly [minimum: number, maximum: number],
): void => {
  const value = record[name.slice(name.lastIndexOf('.') + 1)];
  if (value !== undefined) assertRange(value, name, bounds);
};

const assertOptionalEnum = (value: unknown, name: string, allowed: readonly string[]): void => {
  if (value !== undefined && !allowed.some((option) => option === value)) {
    throw new TypeError(`${name} must be ${allowed.join(' or ')}`);
  }
};

const worldAxisVector = (axis: RenderWorldAxis): RenderVector3 => {
  const sign = axis[0] === '+' ? 1 : -1;
  if (axis.endsWith('x')) {
    return [sign, 0, 0];
  }
  if (axis.endsWith('y')) {
    return [0, sign, 0];
  }
  return [0, 0, sign];
};

/**
 * Mirror render-core's `resolve_world`: the pair is supplied together or not
 * at all, both names are signed axes, and they name different axes. No
 * handedness rule — render-core derives the caller's right as
 * `up × forward`, which makes `(right, up, forward)` right-handed for every
 * one of the 24 non-collinear pairs, so all 24 are legal.
 */
const validateWorld = (world: unknown): void => {
  if (world === undefined) {
    return;
  }
  if (!isRecord(world)) {
    throw new TypeError('world must be an object');
  }
  assertKnownKeys(world, worldKeys, 'world');
  const up = (world['up'] === undefined ? '+y' : world['up']) as RenderWorldAxis;
  const forward = (world['forward'] === undefined ? '+z' : world['forward']) as RenderWorldAxis;
  assertOptionalEnum(up, 'world.up', worldAxes);
  assertOptionalEnum(forward, 'world.forward', worldAxes);
  assertOptionalEnum(world['unit'], 'world.unit', ['meter', 'millimeter']);
  if ((world['up'] === undefined) !== (world['forward'] === undefined)) {
    throw new TypeError('world.up and world.forward must be provided together');
  }
  if (up.slice(1) === forward.slice(1)) {
    throw new TypeError('world.up and world.forward must name different axes');
  }
};

// Indexed reads, so a sparse array's hole fails rather than being skipped.
const isFiniteTriple = (value: unknown): value is RenderVector3 =>
  isUnknownArray(value) &&
  value.length === 3 &&
  [value[0], value[1], value[2]].every((entry) => typeof entry === 'number' && Number.isFinite(entry));

const finiteTriple = (value: unknown, message: string): RenderVector3 => {
  if (!isFiniteTriple(value)) {
    throw new TypeError(message);
  }
  return value;
};

const cameraVector = (value: unknown, name: string, allowZero = false): RenderVector3 => {
  const vector = finiteTriple(value, `${name} must contain three finite numbers`);
  if (!allowZero && Math.hypot(...vector) < minimumCameraVectorLength) {
    throw new TypeError(`${name} must not be zero length`);
  }
  return vector;
};

const degreesPerRadian = 180 / Math.PI;

const orbitElevationRange = [-90, 90] as const;

const dot = (left: RenderVector3, right: RenderVector3): number =>
  left[0] * right[0] + left[1] * right[1] + left[2] * right[2];

/**
 * The declared world's forward, right, and up axes. `right = up × forward`
 * matches render-core's caller basis, so azimuth turns the same way on both
 * sides of the wire.
 */
const orbitBasis = (
  world: RenderWorld | undefined,
): readonly [forward: RenderVector3, right: RenderVector3, up: RenderVector3] => {
  validateWorld(world);
  const up = worldAxisVector(world?.up ?? '+y');
  const forward = worldAxisVector(world?.forward ?? '+z');
  return [
    forward,
    [
      up[1] * forward[2] - up[2] * forward[1],
      up[2] * forward[0] - up[0] * forward[2],
      up[0] * forward[1] - up[1] * forward[0],
    ],
    up,
  ];
};

/**
 * Convert caller-world orbit angles to the unit direction they name.
 *
 * `azimuth` 0 sits on `world.forward` and turns positively toward the
 * caller's right; `elevation` lifts out of that plane toward `world.up`.
 * The result is the inverse of {@link orbitFromDirection} under the
 * same world.
 *
 * @public
 * @param orbit - Azimuth and elevation in degrees, elevation within -90 to 90
 * @param world - Caller coordinate system the angles are read in; omit it for the glTF world
 * @returns The unit direction in caller-world coordinates
 */
export const directionFromOrbit = (orbit: RenderOrbit, world?: RenderWorld): RenderVector3 => {
  if (!isRecord(orbit)) {
    throw new TypeError('orbit must be an object');
  }
  assertKnownKeys(orbit, orbitKeys, 'orbit');
  assertFinite(orbit.azimuth, 'orbit.azimuth');
  assertRange(orbit.elevation, 'orbit.elevation', orbitElevationRange);
  const [forward, right, up] = orbitBasis(world);
  const azimuth = orbit.azimuth / degreesPerRadian;
  const elevation = orbit.elevation / degreesPerRadian;
  const alongForward = Math.cos(elevation) * Math.cos(azimuth);
  const alongRight = Math.cos(elevation) * Math.sin(azimuth);
  const alongUp = Math.sin(elevation);
  return [
    forward[0] * alongForward + right[0] * alongRight + up[0] * alongUp,
    forward[1] * alongForward + right[1] * alongRight + up[1] * alongUp,
    forward[2] * alongForward + right[2] * alongRight + up[2] * alongUp,
  ];
};

/**
 * Convert a caller-world direction to the orbit angles that name it.
 *
 * Magnitude is ignored. `azimuth` comes back normalized to the half-open
 * range -180 (exclusive) to 180 (inclusive). A direction lying exactly on
 * `world.up` or its negative has no azimuth in the horizontal plane, so
 * elevation is ±90 and azimuth is reported as 0.
 *
 * @public
 * @param direction - Non-zero direction in caller-world coordinates
 * @param world - Caller coordinate system the direction is read in; omit it for the glTF world
 * @returns The azimuth and elevation in degrees
 */
export const orbitFromDirection = (direction: RenderVector3, world?: RenderWorld): RenderOrbit => {
  const vector = cameraVector(direction, 'direction');
  const [forward, right, up] = orbitBasis(world);
  const alongForward = dot(vector, forward);
  const alongRight = dot(vector, right);
  // Only the up component is normalized: `asin` needs a unit-length sine,
  // while the `atan2` below is scale-invariant and reads the raw projections.
  const alongUp = dot(vector, up) / Math.hypot(...vector);
  return {
    // `+ 0` folds a negative zero to positive, so a direction opposite
    // `world.forward` reports 180 rather than -180.
    azimuth:
      alongForward === 0 && alongRight === 0
        ? 0
        : Math.atan2(alongRight + 0, alongForward) * degreesPerRadian,
    elevation: Math.asin(Math.min(Math.max(alongUp, -1), 1)) * degreesPerRadian,
  };
};

const validateProjection = (projection: unknown, name: string, framing: RenderCamera['framing']): void => {
  if (projection === undefined) {
    return;
  }
  if (!isRecord(projection)) {
    throw new TypeError(`${name} must be an object`);
  }
  const { kind } = projection;
  if (kind === 'perspective') {
    assertKnownKeys(
      projection,
      framing === 'fit' ? fitPerspectiveProjectionKeys : fixedPerspectiveProjectionKeys,
      name,
    );
    if (projection['verticalFieldOfView'] !== undefined) {
      assertRange(
        projection['verticalFieldOfView'],
        `${name}.verticalFieldOfView`,
        renderImageVerticalFieldOfViewRange,
      );
    }
    if (projection['zoom'] !== undefined) {
      assertRange(projection['zoom'], `${name}.zoom`, renderImageZoomRange);
    }
    return;
  }
  if (kind === 'orthographic') {
    assertKnownKeys(
      projection,
      framing === 'fit' ? fitOrthographicProjectionKeys : fixedOrthographicProjectionKeys,
      name,
    );
    if (framing === 'fixed') {
      assertFinite(projection['verticalSpan'], `${name}.verticalSpan`);
      if (projection['verticalSpan'] <= 0) {
        throw new TypeError(`${name}.verticalSpan must be greater than 0`);
      }
      if (projection['zoom'] !== undefined) {
        assertRange(projection['zoom'], `${name}.zoom`, renderImageZoomRange);
      }
    }
    return;
  }
  throw new TypeError(`${name}.kind must be perspective or orthographic`);
};

const validateCamera = (camera: unknown, name: string): void => {
  if (camera === undefined) {
    return;
  }
  if (!isRecord(camera)) {
    throw new TypeError(`${name} must be an object`);
  }
  if (camera['framing'] === 'fit') {
    assertKnownKeys(camera, fitCameraKeys, name);
    // Only shape is checked here: both fit vectors are optional and render-core
    // defaults them in the declared world. A supplied `up` collinear with
    // `direction` names no roll, which render-core resolves against the
    // declared world rather than refusing.
    if (camera['direction'] !== undefined) {
      cameraVector(camera['direction'], `${name}.direction`);
    }
    if (camera['up'] !== undefined) {
      cameraVector(camera['up'], `${name}.up`);
    }
    if (camera['margin'] !== undefined) {
      assertRange(camera['margin'], `${name}.margin`, renderImageMarginRange);
    }
    validateProjection(camera['projection'], `${name}.projection`, 'fit');
    return;
  }
  if (camera['framing'] !== 'fixed') {
    throw new TypeError(`${name}.framing must be fit or fixed`);
  }
  assertKnownKeys(camera, fixedCameraKeys, name);
  const position = cameraVector(camera['position'], `${name}.position`, true);
  const target = cameraVector(camera['target'], `${name}.target`, true);
  cameraVector(camera['up'], `${name}.up`);
  const direction: RenderVector3 = [
    position[0] - target[0],
    position[1] - target[1],
    position[2] - target[2],
  ];
  if (Math.hypot(...direction) < minimumCameraVectorLength) {
    throw new TypeError(`${name}.position and ${name}.target must not coincide`);
  }
  validateProjection(camera['projection'], `${name}.projection`, 'fixed');
  const clipping = camera['clipping'];
  if (clipping !== undefined) {
    if (!isRecord(clipping)) {
      throw new TypeError(`${name}.clipping must be an object`);
    }
    assertKnownKeys(clipping, clippingKeys, `${name}.clipping`);
    assertFinite(clipping['near'], `${name}.clipping.near`);
    assertFinite(clipping['far'], `${name}.clipping.far`);
    if (clipping['near'] <= 0) {
      throw new TypeError(`${name}.clipping.near must be greater than 0`);
    }
    if (clipping['far'] <= clipping['near']) {
      throw new TypeError(`${name}.clipping.far must be greater than ${name}.clipping.near`);
    }
  }
};

const validateDirection = (value: unknown, name: string): void => {
  const direction = finiteTriple(value, `${name}.direction must contain three finite numbers`);
  if (Math.hypot(...direction) < minimumLightDirectionLength) {
    throw new TypeError(`${name}.direction must not be zero length`);
  }
};

/** Validates one rig light and reports whether it is a point or spot light. */
const validateLight = (light: unknown, name: string): boolean => {
  if (!isRecord(light)) {
    throw new TypeError(`${name} must be an object`);
  }
  const kind = light['kind'] ?? 'directional';
  if (kind !== 'directional' && kind !== 'point' && kind !== 'spot') {
    throw new TypeError(`${name}.kind must be directional, point or spot`);
  }
  assertKnownKeys(light, lightKeys[kind], name);
  if (kind !== 'point') validateDirection(light['direction'], name);
  const [minimum, maximum] = renderImageLightColorRange;
  const colorMessage = `${name}.color must contain three channels between ${minimum} and ${maximum}`;
  const color = finiteTriple(light['color'], colorMessage);
  if (color.some((channel) => channel < minimum || channel > maximum)) {
    throw new TypeError(colorMessage);
  }
  if (kind === 'directional') return false;
  finiteTriple(light['position'], `${name}.position must contain three finite numbers`);
  assertRange(light['intensity'], `${name}.intensity`, renderImagePositionalLightIntensityRange);
  if (light['angle'] !== undefined) assertRange(light['angle'], `${name}.angle`, renderImageSpotAngleRange);
  if (light['penumbra'] !== undefined) assertRange(light['penumbra'], `${name}.penumbra`, [0, 1]);
  return true;
};

/** Validates a present headlamp and reports whether it is switched on. */
const validateHeadlamp = (headlamp: unknown): boolean => {
  if (!isRecord(headlamp)) {
    throw new TypeError('lighting.headlamp must be an object');
  }
  assertKnownKeys(headlamp, headlampKeys, 'lighting.headlamp');
  const { intensity, rightOffset, upOffset } = headlamp;
  if (intensity !== undefined) {
    assertRange(intensity, 'lighting.headlamp.intensity', renderImageLightColorRange);
  }
  for (const [offset, name] of [
    [rightOffset, 'rightOffset'],
    [upOffset, 'upOffset'],
  ] as const) {
    if (offset !== undefined) {
      assertRange(offset, `lighting.headlamp.${name}`, renderImageRigExtentRange);
    }
  }
  return intensity !== 0;
};

const validateEnvironmentCard = (card: unknown, name: string): void => {
  if (!isRecord(card)) {
    throw new TypeError(`${name} must be an object`);
  }
  assertKnownKeys(card, environmentCardKeys, name);
  // The renderer reads directions in single precision and normalizes them
  // scale-safely, so, as the Tau viewer's resolver, only a zero vector is
  // rejected; a component beyond single precision is not finite there.
  const direction = finiteTriple(
    card['direction'],
    `${name}.direction must contain three finite numbers`,
  ).map((axis) => Math.fround(axis));
  if (direction.some((axis) => !Number.isFinite(axis))) {
    throw new TypeError(`${name}.direction must contain three numbers within single precision`);
  }
  if (direction.every((axis) => axis === 0)) {
    throw new TypeError(`${name}.direction must not be zero length`);
  }
  const size = card['size'];
  const [minimum, maximum] = renderImageEnvironmentCardSizeRange;
  if (
    !isUnknownArray(size) ||
    size.length !== 2 ||
    // Indexed reads, so a sparse array's hole fails rather than being skipped.
    [size[0], size[1]].some(
      (side) => typeof side !== 'number' || !Number.isFinite(side) || side < minimum || side > maximum,
    )
  ) {
    throw new TypeError(`${name}.size must contain two numbers between ${minimum} and ${maximum} degrees`);
  }
  assertRange(card['radiance'], `${name}.radiance`, renderImageRadianceRange);
  if (card['roundness'] !== undefined) {
    assertRange(card['roundness'], `${name}.roundness`, renderImageEnvironmentCardRoundnessRange);
  }
  if (card['featherDegrees'] !== undefined) {
    assertRange(card['featherDegrees'], `${name}.featherDegrees`, renderImageEnvironmentCardFeatherRange);
  }
  if (card['rollDegrees'] !== undefined) {
    assertFinite(card['rollDegrees'], `${name}.rollDegrees`);
  }
};

const validateEnvironmentSurround = (surround: unknown): void => {
  const name = 'lighting.environment.surround';
  if (!isRecord(surround)) {
    throw new TypeError(`${name} must be an object`);
  }
  assertKnownKeys(surround, environmentSurroundKeys, name);
  for (const key of ['zenith', 'horizon', 'nadir'] as const) {
    assertRange(surround[key], `${name}.${key}`, renderImageRadianceRange);
  }
};

const validateEnvironment = (environment: unknown): void => {
  if (
    environment === undefined ||
    environment === 'studio' ||
    environment === 'room' ||
    environment === 'none'
  ) {
    return;
  }
  if (!isRecord(environment)) {
    throw new TypeError('lighting.environment must be studio, room, none or an environment object');
  }
  assertKnownKeys(environment, environmentKeys, 'lighting.environment');
  const { preset, surround, cards, intensity, space } = environment;
  if (intensity !== undefined) {
    assertRange(intensity, 'lighting.environment.intensity', renderImageEnvironmentIntensityRange);
  }
  assertOptionalEnum(space, 'lighting.environment.space', ['view']);
  if (preset !== undefined) {
    assertOptionalEnum(preset, 'lighting.environment.preset', ['studio', 'room']);
    if (surround !== undefined || cards !== undefined) {
      throw new TypeError('lighting.environment.preset cannot be combined with surround or cards');
    }
    return;
  }
  if (surround === undefined && cards === undefined) {
    // An object without content used to mean the room by omission.
    throw new TypeError(
      "lighting.environment must state its content: preset, surround or cards (use { preset: 'room' } for the room)",
    );
  }
  if (surround !== undefined) {
    validateEnvironmentSurround(surround);
  }
  if (cards === undefined) {
    return;
  }
  if (!isUnknownArray(cards)) {
    throw new TypeError('lighting.environment.cards must be an array');
  }
  if (cards.length > renderImageMaxEnvironmentCards) {
    throw new TypeError(
      `lighting.environment.cards must contain at most ${renderImageMaxEnvironmentCards} cards`,
    );
  }
  for (const [index, card] of cards.entries()) {
    validateEnvironmentCard(card, `lighting.environment.cards[${index}]`);
  }
};

const validateLighting = (lighting: unknown): void => {
  if (lighting === undefined || lighting === 'studio') {
    return;
  }
  if (!isRecord(lighting)) {
    throw new TypeError('lighting must be studio or a rig object');
  }
  assertKnownKeys(lighting, lightingKeys, 'lighting');
  const { lights, headlamp, ambient, environment, space, exposure } = lighting;
  if (lights !== undefined && !isUnknownArray(lights)) {
    throw new TypeError('lighting.lights must be an array');
  }
  // An explicit lights array without a headlamp replaces the studio headlamp.
  const headlampOn = headlamp === undefined ? lights === undefined : validateHeadlamp(headlamp);
  const capacity = renderImageMaxLights - (headlampOn ? 1 : 0);
  if (lights !== undefined) {
    const positional = lights.filter((light, index) =>
      validateLight(light, `lighting.lights[${index}]`),
    ).length;
    if (lights.length - positional > capacity) {
      throw new TypeError(
        `lighting.lights must contain at most ${capacity} lights${headlampOn ? ' beside the headlamp' : ''}`,
      );
    }
    if (positional > renderImageMaxPositionalLights) {
      throw new TypeError(
        `lighting.lights must contain at most ${renderImageMaxPositionalLights} point and spot lights`,
      );
    }
  }
  if (ambient !== undefined) {
    assertRange(ambient, 'lighting.ambient', renderImageAmbientRange);
  }
  if (exposure !== undefined) {
    assertRange(exposure, 'lighting.exposure', renderImageExposureRange);
  }
  validateEnvironment(environment);
  assertOptionalEnum(space, 'lighting.space', ['view', 'world']);
};

const validateEmitterLights = (lights: unknown): void => {
  if (lights === undefined || typeof lights === 'boolean') return;
  if (!isRecord(lights)) throw new TypeError('emitters.lights must be a boolean or an object');
  assertKnownKeys(lights, emitterLightsKeys, 'emitters.lights');
  assertOptionalRange(lights, 'emitters.lights.gain', renderImageEmitterLightGainRange);
  assertOptionalRange(lights, 'emitters.lights.maxLights', [0, renderImageMaxPositionalLights]);
  if (lights['maxLights'] !== undefined && !Number.isInteger(lights['maxLights']))
    throw new TypeError('emitters.lights.maxLights must be a whole number');
  assertOptionalRange(lights, 'emitters.lights.patchDirectionality', [0, 1]);
};

const validateEmission = (emitters: unknown, bloom: unknown): void => {
  if (emitters !== undefined) {
    if (!isRecord(emitters)) throw new TypeError('emitters must be an object');
    assertKnownKeys(emitters, emittersKeys, 'emitters');
    assertOptionalRange(emitters, 'emitters.threshold', renderImageEmitterThresholdRange);
    validateEmitterLights(emitters['lights']);
  }
  if (bloom === undefined || typeof bloom === 'boolean') return;
  if (!isRecord(bloom)) throw new TypeError('bloom must be a boolean or an object');
  assertKnownKeys(bloom, bloomKeys, 'bloom');
  assertOptionalRange(bloom, 'bloom.strength', renderImageBloomStrengthRange);
  assertOptionalRange(bloom, 'bloom.radius', renderImageBloomRadiusRange);
};

const validateGround = (ground: unknown): void => {
  if (ground === undefined || typeof ground === 'boolean') return;
  if (!isRecord(ground)) throw new TypeError('ground must be a boolean or an object');
  assertKnownKeys(ground, groundKeys, 'ground');
  for (const [key, bounds] of Object.entries(groundRanges))
    assertOptionalRange(ground, `ground.${key}`, bounds);
  if (ground['color'] !== undefined) validateBackground(ground['color'], 'ground.color');
  for (const [part, fields] of Object.entries(groundParts)) {
    const value = ground[part];
    const name = `ground.${part}`;
    if (value === undefined || typeof value === 'boolean') continue;
    if (!isRecord(value)) throw new TypeError(`${name} must be a boolean or an object`);
    assertKnownKeys(value, new Set(Object.keys(fields)), name);
    for (const [key, bounds] of Object.entries(fields)) {
      if (bounds !== undefined) assertOptionalRange(value, `${name}.${key}`, bounds);
      else if (value[key] !== undefined) validateBackground(value[key], `${name}.${key}`);
    }
  }
};

const validateAo = (ao: unknown): void => {
  if (ao === undefined) return;
  if (!isRecord(ao)) throw new TypeError('ao must be an object');
  assertKnownKeys(ao, aoKeys, 'ao');
  assertOptionalRange(ao, 'ao.radiusPixels', [1, 128]);
  assertOptionalRange(ao, 'ao.intensity', [0, 8]);
  assertOptionalRange(ao, 'ao.distanceFalloff', [0.01, 1]);
  assertOptionalRange(ao, 'ao.falloffEndRatio', [0.1, 100]);
  assertOptionalRange(ao, 'ao.falloffRange', [0.01, 1]);
  assertOptionalRange(ao, 'ao.denoiseDepthTolerance', [0.01, 10]);
  if (ao['samples'] !== undefined) {
    assertRange(ao['samples'], 'ao.samples', [1, 64]);
    if (!Number.isInteger(ao['samples'])) throw new TypeError('ao.samples must be an integer');
  }
  assertOptionalRange(ao, 'ao.resolutionScale', [0.25, 1]);
};

const validateVisiblePrimitives = (value: unknown, path: string): void => {
  if (value !== undefined) {
    if (!isUnknownArray(value)) {
      throw new TypeError(`${path} must be an array`);
    }
    const seen = new Set<string>();
    for (const [index, primitive] of value.entries()) {
      const name = `${path}[${index}]`;
      if (!isRecord(primitive)) {
        throw new TypeError(`${name} must be an object`);
      }
      assertKnownKeys(primitive, primitiveRefKeys, name);
      const values = [
        primitive['nodeIndex'],
        primitive['meshIndex'],
        primitive['primitiveIndex'],
      ] as number[];
      if (values.some((value) => !Number.isSafeInteger(value) || value < 0)) {
        throw new TypeError(`${name} indices must be non-negative safe integers`);
      }
      const identity = values.join(':');
      if (seen.has(identity)) {
        throw new TypeError(`${name} duplicates an earlier primitive reference`);
      }
      seen.add(identity);
    }
  }
};

const validatePresentation = (options: CameraCommonOptions): void => {
  assertOptionalBoolean(options.surfaces, 'surfaces');
  assertOptionalBoolean(options.lines, 'lines');
  validateVisiblePrimitives(options.visiblePrimitives, 'visiblePrimitives');
  if (options.sections === undefined) {
    return;
  }
  const { sections } = options;
  if (!isRecord(sections)) {
    throw new TypeError('sections must be an object');
  }
  assertKnownKeys(sections, sectionsKeys, 'sections');
  assertOptionalBoolean(sections['clipSurfaces'], 'sections.clipSurfaces');
  assertOptionalBoolean(sections['clipLines'], 'sections.clipLines');
  const planes = sections['planes'];
  if (!isUnknownArray(planes) || planes.length === 0 || planes.length > renderImageMaxSections) {
    throw new TypeError(`sections.planes must contain between 1 and ${renderImageMaxSections} planes`);
  }
  for (const [index, plane] of planes.entries()) {
    const name = `sections.planes[${index}]`;
    if (!isRecord(plane)) {
      throw new TypeError(`${name} must be an object`);
    }
    assertKnownKeys(plane, sectionPlaneKeys, name);
    cameraVector(plane['point'], `${name}.point`, true);
    cameraVector(plane['normal'], `${name}.normal`);
  }
};

const parseHexColor = (value: string, name = 'background'): readonly [number, number, number, number] => {
  if (!renderImageBackgroundPattern.test(value)) {
    throw new TypeError(`${name} must be #RRGGBB or #RRGGBBAA`);
  }
  const hex = value.slice(1);
  return [
    Number.parseInt(hex.slice(0, 2), 16) / 255,
    Number.parseInt(hex.slice(2, 4), 16) / 255,
    Number.parseInt(hex.slice(4, 6), 16) / 255,
    hex.length === 8 ? Number.parseInt(hex.slice(6, 8), 16) / 255 : 1,
  ];
};

type CameraCommonOptions = Omit<RenderImageSharedOptions, 'format' | 'quality'> & {
  readonly label?: string;
  readonly camera?: RenderCamera;
};

/**
 * Hold an annotated request to the minimum size its overlays stay legible at.
 * `annotated` is decided by the caller because only a singular request renders
 * at the shared width/height: a batch renders at each view's effective size,
 * which the per-view rule in {@link toImagesRequestJson} checks instead.
 */
const validateAnnotatedDimensions = (options: CameraCommonOptions, annotated: boolean): void => {
  if (!annotated) {
    return;
  }
  if (
    (options.width ?? defaultWidth) < renderImageAnnotatedMinDimension ||
    (options.height ?? defaultHeight) < renderImageAnnotatedMinDimension
  ) {
    throw new TypeError(
      `annotated images must be at least ${renderImageAnnotatedMinDimension}x${renderImageAnnotatedMinDimension}`,
    );
  }
};

const validateGradient = (gradient: Record<string, unknown>): void => {
  assertKnownKeys(gradient, gradientKeys, 'background');
  if (gradient['kind'] !== 'linear') throw new TypeError('background.kind must be linear');
  if (gradient['angle'] !== undefined) assertFinite(gradient['angle'], 'background.angle');
  const stops = gradient['stops'];
  if (!isUnknownArray(stops) || stops.length < 2 || stops.length > renderImageMaxGradientStops) {
    throw new TypeError(`background.stops must contain between 2 and ${renderImageMaxGradientStops} stops`);
  }
  let previous = 0;
  for (const [index, stop] of stops.entries()) {
    const name = `background.stops[${index}]`;
    if (!isRecord(stop)) throw new TypeError(`${name} must be an object`);
    assertKnownKeys(stop, gradientStopKeys, name);
    assertRange(stop['offset'], `${name}.offset`, [previous, 1]);
    validateBackground(stop['color'] ?? null, `${name}.color`);
    previous = stop['offset'] as number;
  }
};

const validateBackground = (background: unknown, name = 'background'): void => {
  if (name === 'background' && isRecord(background)) {
    validateGradient(background);
    return;
  }
  if (typeof background === 'string') {
    parseHexColor(background, name);
    return;
  }
  if (
    background !== undefined &&
    (!isUnknownArray(background) ||
      background.length !== 4 ||
      // `Array.from` reads holes as `undefined`, which `some` would skip.
      Array.from(background).some(
        (channel) => typeof channel !== 'number' || !Number.isFinite(channel) || channel < 0 || channel > 1,
      ))
  ) {
    throw new TypeError(`${name} must contain four channels between 0 and 1`);
  }
};

const validateCommon = (options: RenderImageOptions, annotated: boolean): void => {
  if (!['png', 'webp', 'jpeg', 'jpg', 'raw'].includes(options.format)) {
    throw new TypeError('format must be png, webp, jpeg, jpg, or raw');
  }
  if (options.quality !== undefined) {
    assertRange(options.quality, 'quality', renderImageQualityRange);
  }
  validateCameraCommon(options, annotated);
};

const validateCameraCommon = (options: CameraCommonOptions, annotated: boolean): void => {
  if (options.width !== undefined) {
    assertRange(options.width, 'width', renderImageDimensionRange);
  }
  if (options.height !== undefined) {
    assertRange(options.height, 'height', renderImageDimensionRange);
  }
  if (options.lineWidth !== undefined) {
    assertRange(options.lineWidth, 'lineWidth', renderImageLineWidthRange);
  }
  validateWorld(options.world);
  validateCamera(options.camera, 'camera');
  assertOptionalBoolean(options.axes, 'axes');
  assertOptionalBoolean(options.scaleBar, 'scaleBar');
  validateAnnotatedDimensions(options, annotated);
  validateBackground(options.background);
  validateBackground(options.lineColor, 'lineColor');
  validateLighting(options.lighting);
  validateAo(options.ao);
  validateEmission(options.emitters, options.bloom);
  validateGround(options.ground);
  assertOptionalEnum(options.toneMapping, 'toneMapping', ['neutral', 'aces', 'linear', 'none']);
  validatePresentation(options);
};

const normalizedColor = (
  color: RenderColor | undefined,
): readonly [number, number, number, number] | undefined =>
  typeof color === 'string' ? parseHexColor(color) : color;

const normalizedBackground = (background: RenderImageOptions['background']): unknown =>
  typeof background === 'object' && 'kind' in background
    ? {
        ...background,
        stops: background.stops.map((stop) => ({ offset: stop.offset, color: normalizedColor(stop.color) })),
      }
    : normalizedColor(background);

const normalizedGround = (ground: RenderImageOptions['ground']): unknown => {
  if (typeof ground !== 'object') return ground;
  const light =
    typeof ground.light === 'object'
      ? { ...ground.light, color: normalizedColor(ground.light.color) }
      : ground.light;
  return { ...ground, color: normalizedColor(ground.color), light };
};

/**
 * Validate and serialize one request for render-core.
 *
 * @internal
 * @param options - Singular render options
 * @returns The validated JSON request
 */
export const toImageRequestJson = (options: RenderImageOptions): string => {
  const input: unknown = options;
  if (!isRecord(input)) {
    throw new TypeError('options must be an object');
  }
  assertNoLegacyCameraKeys(input, 'options');
  assertKnownKeys(input, singularKeys, 'options');
  validateCommon(options, options.axes === true || options.scaleBar === true || options.label !== undefined);
  if (options.label !== undefined) {
    assertLabel(options.label, 'label');
  }
  return JSON.stringify({
    format: options.format,
    width: options.width,
    height: options.height,
    quality: options.quality,
    world: options.world,
    camera: options.camera,
    lineWidth: options.lineWidth,
    surfaces: options.surfaces,
    lines: options.lines,
    visiblePrimitives: options.visiblePrimitives,
    sections: options.sections,
    background: normalizedBackground(options.background),
    lineColor: normalizedColor(options.lineColor),
    label: options.label,
    axes: options.axes,
    scaleBar: options.scaleBar,
    lighting: options.lighting,
    ao: options.ao,
    toneMapping: options.toneMapping,
    emitters: options.emitters,
    bloom: options.bloom,
    ground: normalizedGround(options.ground),
  });
};

/**
 * Validate and serialize one ordered multi-image request for render-core.
 *
 * @internal
 * @param options - Shared render options and ordered views
 * @returns The validated JSON request
 */
export const toImagesRequestJson = (options: RenderImagesOptions): string => {
  const input: unknown = options;
  if (!isRecord(input)) {
    throw new TypeError('options must be an object');
  }
  assertNoLegacyCameraKeys(input, 'options');
  assertKnownKeys(input, pluralKeys, 'options');
  validateCommon(options, false);
  assertOptionalBoolean(options.timings, 'timings');
  const sharedAnnotated = options.axes === true || options.scaleBar === true;
  const { views } = input;
  if (!isUnknownArray(views) || views.length === 0) {
    throw new TypeError('views must contain at least one view');
  }
  const ids = new Set<string>();
  const normalizedViews: RenderImageView[] = [];
  for (const [index, view] of views.entries()) {
    if (!isRecord(view)) {
      throw new TypeError(`views[${index}] must be an object`);
    }
    if ('world' in view) {
      throw new TypeError(`views[${index}].world is not allowed; world is shared by every view`);
    }
    assertNoLegacyCameraKeys(view, `views[${index}]`);
    assertKnownKeys(view, viewKeys, `views[${index}]`);
    const { id, visiblePrimitives, label, camera, width, height, format, quality } = view;
    if (typeof id !== 'string' || !renderImageViewIdPattern.test(id)) {
      throw new TypeError(`views[${index}].id must match ${viewIdDescription}`);
    }
    if (ids.has(id)) {
      throw new TypeError(`views contains duplicate id ${JSON.stringify(id)}`);
    }
    ids.add(id);
    if (visiblePrimitives !== undefined) {
      if (options.sections !== undefined) {
        throw new TypeError(`views[${index}]: per-view visiblePrimitives with sections is unsupported`);
      }
      validateVisiblePrimitives(visiblePrimitives, `views[${index}].visiblePrimitives`);
    }
    validateCamera(camera, `views[${index}].camera`);
    if (width !== undefined) {
      assertRange(width, `views[${index}].width`, renderImageDimensionRange);
    }
    if (height !== undefined) {
      assertRange(height, `views[${index}].height`, renderImageDimensionRange);
    }
    if (format !== undefined && !['png', 'webp', 'jpeg', 'jpg', 'raw'].some((name) => name === format)) {
      throw new TypeError(`views[${index}].format must be png, webp, jpeg, jpg, or raw`);
    }
    if (quality !== undefined) {
      assertRange(quality, `views[${index}].quality`, renderImageQualityRange);
    }
    if (
      (sharedAnnotated || label !== undefined) &&
      (((width as number | undefined) ?? options.width ?? defaultWidth) < renderImageAnnotatedMinDimension ||
        ((height as number | undefined) ?? options.height ?? defaultHeight) <
          renderImageAnnotatedMinDimension)
    ) {
      throw new TypeError(
        `views[${index}]: annotated images must be at least ${renderImageAnnotatedMinDimension}x${renderImageAnnotatedMinDimension}`,
      );
    }
    if (label !== undefined) {
      assertLabel(label, `views[${index}].label`);
    }
    normalizedViews.push({
      id,
      visiblePrimitives: visiblePrimitives as RenderImageView['visiblePrimitives'],
      label,
      camera: camera as RenderCamera | undefined,
      width: width as number | undefined,
      height: height as number | undefined,
      format: format as RenderImageView['format'],
      quality: quality as number | undefined,
    });
  }
  return JSON.stringify({
    format: options.format,
    width: options.width,
    height: options.height,
    quality: options.quality,
    world: options.world,
    lineWidth: options.lineWidth,
    surfaces: options.surfaces,
    lines: options.lines,
    visiblePrimitives: options.visiblePrimitives,
    sections: options.sections,
    background: normalizedBackground(options.background),
    lineColor: normalizedColor(options.lineColor),
    axes: options.axes,
    scaleBar: options.scaleBar,
    lighting: options.lighting,
    ao: options.ao,
    toneMapping: options.toneMapping,
    emitters: options.emitters,
    bloom: options.bloom,
    ground: normalizedGround(options.ground),
    timings: options.timings,
    views: normalizedViews,
  });
};

/**
 * Derive the singular output filename (`render.raw` for the raw format).
 *
 * @internal
 * @param format - Output image format
 * @returns The singular output filename
 */
export const imageFileName = (format: ImageFormat): string => `render.${format}`;

/**
 * Derive an identified-view output filename (`render-<id>.raw` for raw).
 *
 * @internal
 * @param id - Validated view identifier
 * @param format - Output image format
 * @returns The identified output filename
 */
export const imageViewFileName = (id: string, format: ImageFormat): string => `render-${id}.${format}`;
