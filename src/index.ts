/**
 * `nanoraster` — GLB to image rendering for browsers and Node.js.
 *
 * Picks the wasm (browser worker WebGPU) or napi (Node native) artifact and
 * renders one or many identified views with typed failures. The one-shot
 * functions share one lazily created {@link Renderer} per process and run in
 * sequence; create your own to control its lifetime or power preference.
 *
 */

export { renderImage } from '#render-image.js';
export { encodeRgbaWebp } from '#encode-rgba.js';
export type { EncodeRgbaWebpOptions } from '#encode-rgba.js';
export { renderImages } from '#render-images.js';
export { createRenderer } from '#create-renderer.js';
export type { CreateRendererOptions, Renderer } from '#create-renderer.js';
export { describeAdapter } from '#describe-adapter.js';
export type { AdapterInfo } from '#describe-adapter.js';
export {
  renderImplicitMaxBisections,
  renderImplicitMaxImages,
  renderImplicitMaxSteps,
} from '#render-source.js';
export type {
  RenderImplicitImage,
  RenderImplicitImageFormat,
  RenderImplicitMarch,
  RenderImplicitSurface,
  RenderSource,
} from '#render-source.js';
export { RenderError } from '#render-error.js';
export type { RenderFailureCode } from '#render-error.js';
export { imageMimeTypes } from '#image-file.js';
export type { RenderedImageFile } from '#image-file.js';
export { directionFromOrbit, orbitFromDirection } from '#options.js';
export {
  renderImageAmbientRange,
  renderImageBloomRadiusRange,
  renderImageBloomStrengthRange,
  renderImageAnnotatedMinDimension,
  renderImageBackgroundPattern,
  renderImageDimensionRange,
  renderImageEmitterLightGainRange,
  renderImageEmitterThresholdRange,
  renderImageEnvironmentCardFeatherRange,
  renderImageEnvironmentCardRoundnessRange,
  renderImageEnvironmentCardSizeRange,
  renderImageEnvironmentIntensityRange,
  renderImageExposureRange,
  renderImageLabelMaxLength,
  renderImageLabelPattern,
  renderImageLineWidthRange,
  renderImageLightColorRange,
  renderImageMarginRange,
  renderImageMaxEnvironmentCards,
  renderImageMaxGradientStops,
  renderImageMaxLights,
  renderImageMaxPositionalLights,
  renderImageMaxSections,
  renderImagePositionalLightIntensityRange,
  renderImageQualityRange,
  renderImageRadianceRange,
  renderImageRigExtentRange,
  renderImageSpotAngleRange,
  renderImageVerticalFieldOfViewRange,
  renderImageViewIdPattern,
  renderImageZoomRange,
} from '#options.js';
export type {
  RenderVector3,
  RenderWorld,
  RenderWorldAxis,
  RenderCamera,
  RenderImageOptions,
  RenderImagesOptions,
  RenderImageView,
  RenderOrbit,
  RenderTimings,
  RenderViewTimings,
  RenderSectionSourceTimings,
  RenderedImage,
  RenderedImages,
  RenderedImagesResult,
  RenderAnalyticEnvironment,
  RenderEnvironment,
  RenderEnvironmentCard,
  RenderEnvironmentPreset,
  RenderEnvironmentSurround,
  RenderHeadlamp,
  RenderLight,
  RenderDirectionalLight,
  RenderPointLight,
  RenderSpotLight,
  RenderLighting,
  RenderLightingRig,
  RenderAmbientOcclusion,
  RenderBloom,
  RenderGround,
  RenderGroundContact,
  RenderGroundLight,
  RenderGroundOcclusion,
  RenderGroundPool,
  RenderGroundShadow,
  RenderColor,
  RenderGradient,
  RenderGradientStop,
  RenderEmitters,
  RenderEmitterLights,
  RenderPrimitiveReference,
  RenderSectionPlane,
  RenderSections,
  StrictRenderImagesOptions,
} from '#options.js';
