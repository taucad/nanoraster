# Breaking changes

## 0.x

- `RenderLight` is now the union of `RenderDirectionalLight`,
  `RenderPointLight` and `RenderSpotLight`. Existing directional lights,
  without `kind`, are still valid requests and render the same bytes, but code
  that reads `light.direction` from a `RenderLight` must narrow it first, for
  example by annotating directional lights as `RenderDirectionalLight`.
- Light sources keep their emitted light under ambient occlusion, as in the
  Tau viewer. A material is a light source when the peak channel of its
  emissive colour times its emissive strength reaches `emitters.threshold`
  (default 0.6); AO visibility rises toward 1 by the emitted share of the
  pixel's luminance. Images of models with a light source, rendered with AO,
  change; every other image keeps its bytes. Pass a threshold above every
  emission peak in the model to keep the previous pixels:
  `emitters: { threshold: 65504 }` covers any peak below the half-float
  maximum, which a peak of exactly 65504 still reaches.
- `lighting.environment` is one analytic description, the Tau viewer's softbox
  studio contract. Positional light cards are removed, with
  `RenderLightCard`, `renderImageMaxLightCards` and
  `renderImageLightCardIntensityRange`. A card is now a direction and an
  angular size in degrees with `radiance`, `roundness`, `featherDegrees` and
  `rollDegrees`, and cards add over a `surround` and over each other instead
  of the nearest one hiding the rest. Rewrite a card at `position` with square
  side `s` as `direction: position, size: [a, a]` with
  `a = 2 · atan(s / (2 · |position|))` in degrees, and rename `intensity` to
  `radiance`. Use `renderImageMaxEnvironmentCards` and
  `renderImageRadianceRange` in place of the removed constants.
- An environment object must state its content: `preset`, `surround` or
  `cards`. `{ intensity }` alone, which meant the room by omission, is
  rejected; write `{ preset: 'room', intensity }`. `'room'` names the neutral
  room. `'studio'` is the Tau viewer's default environment, still the room in
  this release, and changes when the viewer's default changes; pass `'room'`
  to keep the room's pixels. Room and default image bytes are unchanged.
- AO follows the Tau viewer's profile H2. `ao.thicknessRatio` is removed:
  GTAO no longer drops horizon samples outside a depth slab, and instead fades
  them toward the tangent-plane horizon by their 3D distance (XeGTAO's smooth
  falloff), tuned by the new `ao.falloffEndRatio` (default 22) and
  `ao.falloffRange` (default 0.8). `distanceFalloff` defaults to 0.5 instead
  of 1, and the denoise no longer trims an isolated outlier tap. Default AO
  image bytes change; replace `thicknessRatio` with `falloffEndRatio`.
- Default rendering follows the Tau viewer, so default image bytes change.
  Ambient occlusion is a port of three.js 0.184's GTAO with the viewer's
  edge-aware denoise and a depth- and normal-guided upsample, in place of the
  hemisphere estimator and its bilateral filters. It reads the mesh's shading
  normals instead of normals reconstructed from depth, and estimates at half
  resolution (`ao.resolutionScale: 0.5`) at every output size instead of only
  above one megapixel.
- AO `intensity` and `distanceFalloff` keep their names and ranges but change
  meaning and default. `intensity` is the exponent on the GTAO visibility,
  default 0.75 instead of 3. `distanceFalloff` is GTAO's distance falloff,
  default 1 instead of a 0.2 depth-rejection fraction. `radiusPixels` becomes
  one world-space radius at the camera target, as in the viewer, rather than
  a fixed screen radius. A request with explicit AO values renders
  differently: start again from `ao: {}` and retune against the new defaults.
- The studio preset is the viewer's dark-scheme rig. Its ambient becomes
  `0.1 × 1.15 / π` instead of `0.1 / π`; pass `ambient: 0.1 / Math.PI` to
  keep the old value. The former `[1, 1, 1]` studio light is now
  `lighting.headlamp`, with the same view-space direction and intensity 1.5. A
  rig without `lights` inherits it. A rig that sets `lights` and omits
  `headlamp` still renders without it, as `lights` replaced the studio light
  before; add `headlamp: {}` to keep it beside your lights, which then share
  `renderImageMaxLights` with it.
- `toneMapping` is new. Its `'neutral'` default is the PBR Neutral operator
  every earlier release applied, so omitting it changes nothing.
- Anti-aliasing and edges follow the viewer. Surfaces render single-sample
  with FXAA instead of 4x multisampling. Edges draw after it with exact
  square-pixel coverage and flat ends instead of round caps, without writing
  depth, so overlapping edges darken where they cross. Wireframe surfaces give
  up half the stroke plus half a pixel of depth slope, which can show a faint
  tick where a hidden edge meets an outline. There is no option to restore the
  multisampled output.
- A `background` is blended in sRGB, `sRGB(c)·a + bg·(1 − a)`, as the
  viewer's page and any browser show the transparent image over it, instead
  of in linear light. Partly covered silhouette and edge pixels over a
  background change; covered pixels, empty pixels and transparent output do
  not.

- Ambient occlusion is enabled by default for single images and batches.
  Use `ao: { intensity: 0 }` to retain rendering without AO. Omitted options
  and `ao: {}` select the same default; radius, intensity and falloff remain
  configurable per invocation. This intentionally changes default image bytes
  and adds the AO rendering cost.

The package has no compatibility commitments before its first stable release.

- Sections no longer fail on topology. A source with an open seam, a sliver or
  index-collapsed triangle, a non-manifold or inconsistently oriented edge, a
  non-manifold vertex link, ambiguous shell ownership or a multi-shell work
  ceiling renders instead of returning a `sections: topology:` or
  `sections: cap:` `parse` error. Its closed cut loops are filled and its open
  chains are stroked in `#DD003F`.
- Only an incomplete index list, an index past the vertex data, a non-finite
  position and a coordinate beyond the fixed-point range still fail. A plane
  with more overlapping cap regions than the pair ceiling is capped without
  overlap stripes, and a true cut ring smaller than the fixed-point quantum is
  dropped. `timings.sections` replaces the error as the signal:
  `certified: false` says a source was sliced directly rather than capped
  exactly, and `openChains` counts its cut chains that did not close. Neither
  alone proves the mesh is open; a closed but pinched solid is uncertified
  with no open chains.
- `RenderTimings` gains a required `sections` array of
  `RenderSectionSourceTimings` (`plane`, `nodeIndex`, `meshIndex`,
  `primitiveIndex`, `certified`, `closedLoops`, `openChains`). It is empty
  without sections. Exact snapshots of timings and consumers enumerating its
  keys must add it.

- Top-level `phi`, `theta`, `up`, `projection`, and `margin` are replaced by a
  tagged `camera`. Fitted cameras use Cartesian `direction` and `up`; fixed
  cameras use `position`, `target`, and `up` with field of view or orthographic
  span, zoom, and optional clipping. Each batch view owns an optional complete
  camera. `lineWidth` is now public and measured in output pixels instead of
  scaling with image height; its default is `3`. Removed wire keys fail with
  the replacement path. Fit is geometry-tight over referenced draw positions,
  preserves the requested rectilinear field of view, and may translate its
  optical axis while preserving `direction`; `margin` is a minimum contained
  border rather than an exact fill promise.

  To preserve an old `(phi, theta, up)` view, convert degrees to radians as
  `p = phi * Math.PI / 180` and `t = theta * Math.PI / 180`, then use the
  matching former up-axis formula:

  ```typescript
  const direction =
    up === 'x'
      ? [Math.cos(p), Math.sin(p) * Math.cos(t), Math.sin(p) * Math.sin(t)]
      : up === 'z'
        ? [Math.sin(p) * Math.cos(t), Math.sin(p) * Math.sin(t), Math.cos(p)]
        : [Math.sin(p) * Math.cos(t), Math.cos(p), -Math.sin(p) * Math.sin(t)];
  ```

  The last branch is the old default `up: 'y'`. Put `direction` and the
  corresponding Cartesian screen-up vector inside `camera: { framing: 'fit',
... }`.

- The default fitted camera is measured in the declared caller world rather
  than fixed to one vector: 45 degrees of azimuth from `world.forward` and 30
  degrees of elevation above the world horizontal plane, with screen `up` the
  declared `world.up`. A request that declares a `world` other than the glTF
  default and omits `camera.direction` therefore renders from a different
  viewpoint; a +Z-up caller was framed from about 37.8 degrees of elevation.
  Pass `direction: [0.6123724357, 0.5, 0.6123724357]` to keep the old vector,
  and re-record byte-locked snapshots of default-camera renders in those
  worlds. Renders in the glTF default world are unchanged, byte for byte.

  The `directionFromOrbit` and `orbitFromDirection` exports use the
  same angles. Their azimuth is zero on `world.forward` and positive toward the
  viewer's right, which is not the convention of the removed `phi` and `theta`
  options; the formulas above remain the migration path for those.

- `RenderTimings` changes from `{ parse, setup, views }` to the following
  required shape:

  ```typescript
  {
    parse, setup, capBuild, upload,
    peakReadbackBytes, glbParses, adapterDeviceRequests, pipelineSets,
    presentationBuilds, sceneUploads, targetAllocations,
    views: [{ id, render, overlay, encode }],
  }
  ```

  `setup` is now the inclusive renderer-acquisition, presentation, cap-build,
  and upload interval; `capBuild` and `upload` expose two included stages.
  Exact snapshots and consumers enumerating timing keys must add the resource
  counters and the two stage fields.

- WebP `quality` values below `1` encode lossy instead of being ignored. A
  request that passed an explicit `quality` under a lossless-only release now
  produces a lossy file; drop the option or pass `1` to keep lossless output.
  Lossless WebP bytes also differ from earlier releases: a vendored encoder
  update changed them once, and restoring the fork's deterministic Huffman
  tie-break — which that update had dropped, letting the native and wasm
  artifacts disagree — changed them again. Byte-locked WebP snapshots need
  re-recording; a committed fingerprint table now keeps both artifacts
  identical.
- `renderGlbToImage` and `renderGlbToImages` are now `renderImage` and
  `renderImages`. No aliases are kept. Direct consumers of the native addon
  rename too (`renderImage`/`renderImages`), and every addon render entry now
  returns a Promise instead of blocking; the wasm `Renderer` class exposes
  `render_image`/`render_images`.
- Synthesized filenames are `render.<format>` and `render-<id>.<format>`
  instead of `thumbnail.*`. Match results by their documented order or by the
  `id` you supplied, not by name.
- `createRenderImageOptions` and `createRenderImagesOptions` are deleted.
  Write `{ ... } as const satisfies RenderImageOptions` (or
  `RenderImagesOptions`) on the variable instead: the same literal
  preservation and key checking, with no helper to import. The option type
  itself is still imported:
  `import type { RenderImageOptions } from 'nanoraster'`.
- `includeLabel` is deleted. Setting `label` is what draws it; omit it and no
  label is drawn. In a batch call this is per view, so a sheet can label some
  views and not others. Direct consumers of the native addon or the wasm class
  drop the wire field too.
- `includeAxes` and `includeScale` are now `axes` and `scaleBar`, on the wire
  as well. Same booleans, same `false` defaults. `scaleBar` rather than
  `scale`, because a bare `scale` next to `width` and `height` reads as image
  scaling.
- The `RenderImageFormat`, `RenderUpAxis` and `RenderProjection` type aliases
  are no longer exported. Name the literal unions they stood for:
  `'png' | 'webp' | 'jpeg' | 'jpg' | 'raw'`, `'x' | 'y' | 'z'` and
  `'perspective' | 'orthographic'`.
- A one-shot render now leaves a GPU device alive for the rest of the process
  or worker. The one-shot functions share one renderer, created on the first
  call and never disposed, instead of creating and destroying a device per
  call. Use `createRenderer` when the device's lifetime or power preference
  matters.
- `format` is required on every image request at the wire, not only in
  TypeScript. The render core's `"png"` fallback is deleted, so a request to
  the native addon or the wasm module that names no format fails with
  `parse: format is required`.
- The benchmark surface is gone from the published artifacts. The native
  addon no longer exports `benchCodecs`, `benchMultiView` or
  `codecConformance`, and the wasm module no longer exports `bench_codecs`,
  `bench_multi_view` or `codec_conformance`. They sit behind a default-off
  `bench` cargo feature; build the crates with `--features bench` if you need
  them. Rendered pixels are unchanged; the WebP byte changes are the ones
  documented above.

## Neutral-room studio profile

The built-in studio intentionally changes pixels: captured neutral-room IBL,
one view-space light `[1,1,1]` at radiance `[1.5,1.5,1.5]`, ambient `0.1 / π`,
integrated GGX and PBR Neutral replace analytic lighting and ACES. Authored
PBR factors are unchanged. Unlit materials now receive exposure and the
output transform, matching the Three.js reference. Refresh image baselines
only after reviewing the v8 benchmark identity and paired material fixtures.
