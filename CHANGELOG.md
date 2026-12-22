## 0.13.3 (2026-12-22)

### 🩹 Fixes

- An implicit surface whose function overstates its distance no longer loses ([#169](https://github.com/taucad/nanoraster/pull/169))
  pixels on thin walls. The march holds a safe radius to the distance the ray
  travelled since its last sample, and a step from a held radius takes half of
  it. A scaled ellipsoid used as a scoop returns such distances near its centre.
  A function that returns its distance draws as before.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.13.2 (2026-12-18)

### 🩹 Fixes

- An implicit surface casts its ground shadow from its own shape. Two ([#166](https://github.com/taucad/nanoraster/pull/166))
  orthographic passes trace a 64 x 64 grid of vertical rays through the
  surface with its own march, and the spans close into a solid that the ground
  bakes like a mesh. The surface's bounding box no longer casts a square
  shadow sized to its declared bounds. A surface that no ray finds casts
  nothing. Mesh scenes are unchanged.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.13.1 (2026-12-17)

### 🩹 Fixes

- Section caps triangulate with `i_triangle` 0.53, which resolves ([#161](https://github.com/taucad/nanoraster/pull/161))
  RUSTSEC-2026-0685. Cap geometry and every rendered pixel are unchanged.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.13.0 (2026-12-17)

### 🚀 Features

- Place implicit-surface hits on the surface. A step that lands past the ([#160](https://github.com/taucad/nanoraster/pull/160))
  surface, as a distance that overestimates carries it into a thin wall, is now
  bisected back onto it in the colour and ambient-occlusion passes instead of
  being shaded where it landed, which drew dark slits and banding on thin
  shells. This changes the pixels of such surfaces; `march: { bisections: 0 }`
  restores the previous hits.

  The implicit input takes `march`, the new `RenderImplicitMarch`:
  `bisections` (0 to 24, default 12, the new `renderImplicitMaxBisections`),
  `unresolved` (`'background'`, the default, or `'surface'`: a ray that runs
  out of steps searches the rest of its path for a crossing, else takes its
  closest approach), `relaxation` (over-relaxed steps from 1 to below 2 with a
  fallback to the safe step), `normalOffset` in the surface's units, and
  `gradient`, which shades with the source's `fn gradient(p: vec3f) -> vec4f`
  where its `w` is above 0.5.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.12.0 (2026-12-16)

### 🚀 Features

- Render implicit surfaces. Every render entry point now takes a `RenderSource`: ([#158](https://github.com/taucad/nanoraster/pull/158))
  GLB bytes as before, or `{ implicit }`, WGSL that defines
  `fn sdf(p: vec3f) -> f32` and may define `fn material(p: vec3f)`, inside
  declared bounds, with named `override` parameters, a step cap and a step
  scale.

  The source's own `material` colours every point and every section cap, and
  wins over the constant `material` option. Up to four 2D or 3D images reach
  the source as `nr_image_2d_<i>` or `nr_image_3d_<i>` with
  `nr_image_sampler_<i>`.

  The source is compiled before any frame: naga in the addon, the browser's
  compiler under an error scope in the wasm build. A source that does not
  compile rejects with the new `RenderFailureCode` `'shader'`, so an exhaustive
  `switch` over the codes needs one more case. Mesh and implicit surfaces share
  one lighting text; GLB pictures are unchanged.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.11.3 (2026-12-14)

### 🩹 Fixes

- A fixed camera inside the subject now keeps the triangles that cross the camera plane when it passes `clipping`. The near plane derived from vertex depths cannot see a triangle that spans the camera plane, so it cut the nearest part of the model away, and a smaller explicit `near` was raised to it. Once referenced geometry reaches the camera plane, an explicit `near` is now used as given; `far` is still tightened. While every referenced vertex stays in front of the camera, clip planes and output bytes are unchanged. ([#156](https://github.com/taucad/nanoraster/pull/156))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.11.2 (2026-12-12)

### 🩹 Fixes

- Browser renders no longer pay for material layers the scene does not use: absent transmission and iridescence are compiled out of the surface shader, clearcoat lighting is skipped without clearcoat, and each surface pipeline variant compiles on its first draw instead of all four up front. On a software WebGPU adapter (SwiftShader), where every branch of the surface shader runs on every fragment, a six-view 1600-pixel capture with ambient occlusion and a ground renders about 25% faster warm and 33% faster cold. Output bytes are unchanged. ([#154](https://github.com/taucad/nanoraster/pull/154))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.11.1 (2026-12-11)

### 🩹 Fixes

- With an opaque `background`, the `ground`'s floor and light pool now draw over the finished frame after anti-aliasing and the edges, depth-tested against the surfaces, as the Tau viewer's overlay draws them: the contact shadow covers the outer half of the edge strokes along the part's floor-side silhouette and, where the surfaces' edge bias puts them behind the floor, the part's lowest pixels, and anti-aliasing no longer blends the floor into silhouettes. Renders with an opaque background and a ground change; every other request keeps its bytes. ([#153](https://github.com/taucad/nanoraster/pull/153))
- An opaque `background`, flat or gradient, and the `ground` over it now lie behind the surfaces in linear light before anti-aliasing and the edges, as the Tau viewer draws its backdrop, and the glow joins them before anti-aliasing as the viewer's does. Silhouette, edge and glow pixels over an opaque background change; over a transparent or translucent background the composite keeps its bytes. Separately, ground occlusion now dims indirect light only, as the viewer's frames show, so any render with ground occlusion, whatever its background, is brighter near the floor. ([#151](https://github.com/taucad/nanoraster/pull/151))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.11.0 (2026-12-11)

### 🚀 Features

- Light sources glow as they do in the Tau viewer. `bloom` draws three.js `BloomNode` glow from light sources alone, screen-blended over the finished image and its background (`true` for the viewer's strength 0.8 and radius 0.4, or overrides), and `emitters.threshold` (default 0.6) defines a light source by its peak emissive channel times strength. Ambient occlusion no longer darkens a light source's emitted light, so images of models with a light source change; other images keep their bytes. [BREAKING_CHANGES.md](https://github.com/taucad/nanoraster/blob/main/BREAKING_CHANGES.md) has the details. ([#147](https://github.com/taucad/nanoraster/pull/147))
- `lighting.environment` becomes one analytic description that reproduces the Tau viewer's softbox studio: a graded `surround` plus up to 16 rounded, feathered `cards` sized in degrees, evaluated exactly as the viewer's `evaluateViewerStudioRadiance` and prefiltered at run time. `'room'` and `{ preset }` name an environment explicitly; an environment object without content is rejected. Positional light cards and their constants are removed, and `'studio'` remains the room in this release. Room and default image bytes are unchanged; [BREAKING_CHANGES.md](https://github.com/taucad/nanoraster/blob/main/BREAKING_CHANGES.md) has the migration. ([#144](https://github.com/taucad/nanoraster/pull/144))
- `ground` draws the Tau viewer's floor under the visible surfaces: a soft area shadow baked per visible set, a contact seam, a floor light, ground occlusion on the model, and an optional pool of light from point and spot lights. `true` takes the viewer's dark scheme. Each part takes `true`, `false` or overrides (`RenderGround`, `RenderGroundShadow`, `RenderGroundContact`, `RenderGroundLight`, `RenderGroundOcclusion`, `RenderGroundPool`). Images without a ground keep their bytes. ([#150](https://github.com/taucad/nanoraster/pull/150))
- `background` takes a linear gradient as well as a colour, as CSS `linear-gradient` draws it and the Tau viewer draws its backdrop: `{ kind: 'linear', angle?, stops }` with two to eight stops (`renderImageMaxGradientStops`), blended in sRGB with premultiplied alpha and dithered by half an 8-bit step. `RenderColor` names the colour form that `background` and `lineColor` already took. Images without a gradient keep their bytes. ([#149](https://github.com/taucad/nanoraster/pull/149))
- Point and spot lights, as three.js's `PointLight` and `SpotLight` with decay 2: `lighting.lights` entries with `kind: 'point'` or `kind: 'spot'`, at most four (`renderImageMaxPositionalLights`), placed in `lighting.space`. `emitters.lights` derives them from light sources as the Tau viewer does: one per source material, a spot for a patch and a point light for a closed body, strongest first, after the rig's own (`true` for the viewer's gain 30, four lights and patch directionality 0.35, or overrides). Images without point, spot or derived lights keep their bytes. `RenderLight` becomes a union; [BREAKING_CHANGES.md](https://github.com/taucad/nanoraster/blob/main/BREAKING_CHANGES.md) has the details. ([#148](https://github.com/taucad/nanoraster/pull/148))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.10.0 (2026-11-17)

### 🚀 Features

- Match the Tau viewer's ambient occlusion profile H2: GTAO fades horizon samples by their 3D distance (XeGTAO's smooth falloff, new `ao.falloffEndRatio` and `ao.falloffRange`) instead of cutting them at a depth slab, `distanceFalloff` defaults to 0.5, and the denoise no longer trims outliers. `ao.thicknessRatio` is removed; [BREAKING_CHANGES.md](https://github.com/taucad/nanoraster/blob/main/BREAKING_CHANGES.md) has the migration. ([#140](https://github.com/taucad/nanoraster/pull/140))

### 🩹 Fixes

- Override minimatch to 11.0.1 in development dependencies to clear GHSA-g3hv-75wg-m249 ([#132](https://github.com/taucad/nanoraster/pull/132))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.9.0 (2026-11-05)

### 🚀 Features

- Render like the Tau viewer by default, and expose the viewer's ambient occlusion, light rig and tone mapping as options. Default images change, and AO `intensity` and `distanceFalloff` change meaning; [BREAKING_CHANGES.md](https://github.com/taucad/nanoraster/blob/main/BREAKING_CHANGES.md) has the migration. ([#130](https://github.com/taucad/nanoraster/pull/130))

  Ambient occlusion ports three.js 0.184's GTAO with the viewer's edge-aware denoise and a depth- and normal-guided upsample, replacing the hemisphere estimator. The AO depth pass also writes view-space mesh normals, which every AO pass reads as the viewer's normal render target provides them. The defaults are the viewer's: intensity 0.75, distance falloff 1, half-resolution estimate. `ao.thicknessRatio`, `ao.denoiseDepthTolerance`, `ao.samples` and `ao.resolutionScale` tune the estimator and its filters.

  The studio preset is the viewer's dark-scheme rig: the neutral room, a camera-relative `lighting.headlamp` and ambient `0.1 × 1.15 / π`. `lighting.environment: { cards, intensity }` prefilters rectangular light cards into the environment, as the viewer prefilters its Lightformers, or scales the room. A rig may omit `lights`; one that sets `lights` without `headlamp` still renders without the headlamp.

  Add `toneMapping`: `'neutral'` (the default, unchanged), `'aces'`, `'linear'` or `'none'`, matching three.js's operators.

  Add `lineColor` to replace every authored line colour with one sRGB colour.

  Surfaces render single-sample and take the viewer's FXAA, and edges draw after it with the viewer's exact square-pixel coverage, flat ends and surface depth margin (half the stroke plus half a pixel); edges no longer write depth. This replaces 4x multisampling, so silhouette and edge pixels change. A `background` is blended in sRGB, as the viewer's page shows its canvas, instead of in linear light.

  Drop the N8AO blue-noise texture that the GTAO port left unused: the WASM shrinks by 66,148 bytes (65,524 Brotli-compressed) and the Linux x64 native addon by 66,520 bytes.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.8.0 (2026-10-29)

### 🚀 Features

- Support exports up to 8192 pixels per axis with conditional transparency and readback storage and independently budgeted ambient occlusion. ([#125](https://github.com/taucad/nanoraster/pull/125))

  Specialize geometry visitors to reduce fitted-camera CPU setup without changing geometry, clipping or output.

  Enable ambient occlusion by default for native and WASM images, with per-call controls and an explicit zero-intensity opt-out. Retain native-resolution thumbnails and half-resolution large-image AO, and refresh the AO-enabled website demo.

### ❤️ Thank You

- Richard Fontein @rifont

## 0.7.1 (2026-10-19)

### 🩹 Fixes

- Wireframe surfaces now give up exactly half the stroke width of depth slope, not half plus one pixel, so a hidden edge that ends on a face's outline (the far flank edges of a gear tooth) no longer shows through as a short tick past it. Visible edges keep their full width. ([#122](https://github.com/taucad/nanoraster/pull/122))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.7.0 (2026-10-19)

### 🚀 Features

- Never refuse a section cap. A source that does not certify as closed manifold shells (an open surface, a crack, a non-manifold edge or vertex, a sliver triangle) is sliced directly: every closed loop is filled and every open chain is outlined in `#DD003F`. Timed calls report each cut source's loop and chain counts in `timings.sections`, and cap construction no longer certifies sources that no plane reaches. ([#120](https://github.com/taucad/nanoraster/pull/120))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.6.1 (2026-10-17)

### 🩹 Fixes

- Clear the moderate and low OSV advisories in development and docs dependencies ([#112](https://github.com/taucad/nanoraster/pull/112))
- Accept nonnegative KHR_materials_specular color factors above one, preserving native brass materials and the shader's energy-conserving Fresnel clamp. ([#116](https://github.com/taucad/nanoraster/pull/116))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.6.0 (2026-10-12)

### 🚀 Features

- Render triangle primitives without NORMAL with glTF's implicit flat normals instead of rejecting them ([#109](https://github.com/taucad/nanoraster/pull/109), [#108](https://github.com/taucad/nanoraster/issues/108))

### 🩹 Fixes

- Clear the high and critical npm audit advisories in development and docs dependencies ([#107](https://github.com/taucad/nanoraster/pull/107))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.7 (2026-09-29)

### 🩹 Fixes

- Link Tau attribution to the available Tau repository ([77a0553](https://github.com/taucad/nanoraster/commit/77a0553))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.6 (2026-09-29)

### 🩹 Fixes

- Add per-view primitive selection to batch rendering ([#99](https://github.com/taucad/nanoraster/pull/99))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.5 (2026-09-28)

### 🩹 Fixes

- Accept large backed GLB accessors and GPU-sized embedded textures during image capture ([#97](https://github.com/taucad/nanoraster/pull/97))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.4 (2026-09-26)

### 🩹 Fixes

- Free a renderer's retired render targets as soon as they are replaced instead of leaving them to the browser's garbage collector, which let GPU memory accumulate until a later render failed with `gpu: map_async` on WebGPU devices with a fixed memory budget ([#95](https://github.com/taucad/nanoraster/pull/95))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.3 (2026-09-26)

### 🩹 Fixes

- Refresh the Rust dependencies behind the native addons and the WASM build: napi 3.12, wasm-bindgen 0.2.128, wgpu 30.0.1 and jpeg-encoder 0.7.1 ([#72](https://github.com/taucad/nanoraster/pull/72))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.2 (2026-09-25)

### 🚀 Features

- Render standard glTF physical materials and embedded textures: metallic-roughness factors and maps, the ratified material extensions, transmission, emissive HDR and a final tone-map pass. This merged without a Version Plan and shipped in 0.5.2 unannounced; the entry was added after release. ([#86](https://github.com/taucad/nanoraster/pull/86))

### 🩹 Fixes

- Keep AO shading stable on small CAD parts and thin silhouettes ([#87](https://github.com/taucad/nanoraster/pull/87))
- Publish installable preview package graphs from trusted pull requests after the release-shaped tarballs pass CI. ([#79](https://github.com/taucad/nanoraster/pull/79))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.1 (2026-09-09)

### 🩹 Fixes

- Restore the standalone RGBA-to-WebP encoder and backend-free options entry point expected by 0.5.0 consumers. ([#77](https://github.com/taucad/nanoraster/pull/77))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.5.0 (2026-09-09)

### 🚀 Features

- BREAKING: The default fitted camera is now measured in the declared caller ([#61](https://github.com/taucad/nanoraster/pull/61))
  world — 45° azimuth from `world.forward` toward the caller's right and 30°
  elevation above the horizontal plane, with `up` defaulting to `world.up`.
  Renders that declared a non-default `world` and omitted `camera.direction`
  change framing (0.4.x framed a +Z-up caller at ~37.8° elevation); renders in
  the default world stay byte-identical. To keep the 0.4.x framing, pass
  `direction: [0.6123724357, 0.5, 0.6123724357]` explicitly.

  Resolve a camera `up` that is collinear with its view direction against the
  declared caller world instead of rejecting the request. Such a pair leaves
  screen-up undefined — `cross(up, direction)` is zero — so screen-up takes the
  first declared world axis that names a roll: `world.forward`, or `world.up`
  for a view running along `world.forward`.

  A fitted camera at ±90° of elevation renders without spelling an `up` out, and
  so does a fixed camera whose `up` runs along its own view direction. Only
  requests that raised
  `direction and up must not be collinear` change: every request that renders
  keeps its bytes. Non-finite or zero-length vectors, and a `position` equal to
  its `target`, are rejected as before.

  Add `directionFromOrbit` and `orbitFromDirection` with the
  `RenderOrbit` type: world-aware conversion between orbit angles and Cartesian
  `direction`, azimuth zero on `world.forward`. This convention is the pair's
  own, not the removed `phi`/`theta` one.

  Raise the section-plane limit from six to eight simultaneous planes.

  Build the wasm artifact at full optimization again: the hero render drops
  from ~13 ms to ~7 ms (lossless WebP encode 2.6x faster) for ~54 KB more
  brotli transfer, with byte-identical output. A CI encode-speed ratchet now
  guards the regression class that shipped the slowdown.

- BREAKING: Replace top-level `phi`, `theta`, `up`, `projection`, and `margin` ([#55](https://github.com/taucad/nanoraster/pull/55))
  with a Cartesian `camera` whose `framing` is `fit` or `fixed`. Fitted cameras
  take `direction` and `up`; fixed cameras take `position`, `target`, and `up`
  with an explicit perspective or orthographic projection.

  To preserve an old `(phi, theta, up)` fitted view, convert the angles from
  degrees to `p` and `t` radians and use the matching `direction`:
  - X-up: `[cos(p), sin(p) * cos(t), sin(p) * sin(t)]`
  - Y-up: `[sin(p) * cos(t), cos(p), -sin(p) * sin(t)]`
  - Z-up: `[sin(p) * cos(t), sin(p) * sin(t), cos(p)]`

  Use the corresponding positive unit axis as camera `up`. At or near a pole
  (`abs(dot(direction, up)) >= 0.999`), use positive Z for legacy Y-up and
  positive Y for legacy X-up or Z-up. Batch views now carry an optional complete
  `camera`.

  `lineWidth` is public, measured in output pixels, and defaults to a flat `3`
  at every image size rather than scaling with image height.

- BREAKING: Add a shared `world` declaration for camera, section, world-light, ([#56](https://github.com/taucad/nanoraster/pull/56))
  axes, and scale-bar values. Spatial request values are interpreted in that
  caller coordinate system; omitting `world` preserves glTF +Y-up, +Z-forward,
  metre semantics. Submitted GLB bytes are not rewritten.

  BREAKING: Expand `RenderTimings` from `{ parse, setup, views }` to stage and
  resource evidence: `parse`, `setup`, `capBuild`, `upload`,
  `peakReadbackBytes`, `glbParses`, `adapterDeviceRequests`, `pipelineSets`,
  `presentationBuilds`, `sceneUploads`, `targetAllocations`, and `views`.
  `setup` now covers renderer acquisition plus presentation and upload work.

  Also add renderer-neutral surface and authored-line switches, exact glTF
  primitive selection, and deterministic multi-plane section views with striped
  caps.

- Consume validated `EXT_mesh_manifold` topology for deterministic section caps. ([#61](https://github.com/taucad/nanoraster/pull/61))

### 🩹 Fixes

- Build browser artifacts with Rust 1.98, wasm-pack 0.15, and exact-pinned Binaryen 132. ([#58](https://github.com/taucad/nanoraster/pull/58))
- Close valid section cuts through paired halfedges, including Racing Drone symmetry planes. ([#60](https://github.com/taucad/nanoraster/pull/60))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.4.1 (2026-08-23)

### 🩹 Fixes

- The release smoke now accepts both 32-bit ARM platform packages. The hard-float ABI carries no libc selector, so npm installs the pair on an armv7 host and the loader picks one; the smoke reads the loaded shared objects to prove it picked the one under test. A rule derived from the configured targets still rejects any other pairing, and an emulated armv7 row joins the registry smoke so a release exercises it. ([#53](https://github.com/taucad/nanoraster/pull/53))
- Refuse to render on a 32-bit ARM Linux host whose Vulkan driver is mesa's lavapipe from mesa 23 onwards, where the driver faults mid-render and takes the process down. `renderImage` and `createRenderer` now reject with a `RenderError` carrying the new code `driver-unsupported`, whose message names the upstream defect. Older lavapipe releases and every other platform render as before. Set `NANORASTER_ALLOW_UNSUPPORTED_DRIVER=1` to render on a refused driver anyway. ([#54](https://github.com/taucad/nanoraster/pull/54))
- The compatibility table no longer holds a row waiting for a promotion its render job already earned. Nine rows read `Pending` although the 0.4.0 release run rendered on each of them, because the legend's promotion rule had no enforcement behind it. A row that stays `Pending` while a release requires the job it cites now fails the compatibility test, so the table cannot lag the release it shipped. ([#51](https://github.com/taucad/nanoraster/pull/51))
- Derive the platform-package contract from `package.json.napi` without importing the NAPI-RS CLI. The job that verifies published provenance checks the repository out and reads the registry, so it installs nothing, and the development dependency behind the target parser left it unable to load the verifier at all. The derivation is held to the CLI's own parser by a unit test, and to the generated `npm/` tree by the assembly check that compares them. ([#48](https://github.com/taucad/nanoraster/pull/48))
- Verify every continuous integration artifact download landed before its consumer runs, and retry the download once when it did not, so a silently empty download fails at the boundary that caused it rather than as an unrelated missing-file error minutes later. ([#47](https://github.com/taucad/nanoraster/pull/47))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.4.0 (2026-08-22)

### 🚀 Features

- Uplift the vendored lossy WebP encoder: per-macroblock intra mode selection (16×16 and 4×4) chosen by rate-distortion cost, skip flags, a rounding quantizer, a nonlinear quality-to-quantizer curve, and quality-proportional loop filtering. On the ten-example corpus at quality 0.9, lossy output is 41 percent smaller than lossless, versus 10 percent with the previous encoder; a 292-byte wordmark whose lossless encoding is already tiny is the one exception. Lossless output is byte-identical. ([#28](https://github.com/taucad/nanoraster/pull/28))
- Add a persistent renderer. `createRenderer` returns a `Renderer` that keeps the GPU device, shader, and pipelines alive across calls, with `dispose()` and `using` support, transparent device-loss recovery, and output byte-identical to the one-shot functions. ([#34](https://github.com/taucad/nanoraster/pull/34))

  The one-shot functions themselves now share one renderer per process instead of creating and destroying a device per call: the first call pays the bring-up and later calls reuse it (27 ms then 3.4 ms at 768×576 on an Apple M2 Pro), calls run in call order so `Promise.all` over one-shot renders no longer races several devices, and render targets above 2048² are dropped after each call. That shared renderer uses the default `'high-performance'` power preference and lives until the process or worker exits; hold a `createRenderer` handle to control either.

  Plan entries in `renderImages` gain per-view `width`, `height`, `format`, and `quality` overrides that flow into per-entry filenames and literal MIME types. `timings: true` attaches stage timings (`parse`, `setup`, and per-view `render`, `overlay`, `encode`, all in milliseconds) to the result as `RenderTimings`. `describeAdapter` returns an `AdapterInfo` (`{ backend, name, deviceType }`), resolves `undefined` when no adapter is available rather than rejecting, takes the same `CreateRendererOptions` as `createRenderer` so a `'low-power'` adapter can be described, and in browsers reads `navigator.gpu` directly. The native addon's `describeAdapter` returns `null` for the same case. `RenderError` keeps the value it wraps as its `cause`. `RenderedImagesResult` and `StrictRenderImagesOptions` are exported so the `Renderer` type's parameter and return types can be named.

  Add raw output. `format: 'raw'` skips the encoder and returns the frame itself as an ordinary `RenderedImageFile`: `bytes` is straight-alpha, sRGB-encoded RGBA8, exactly `width * height * 4` bytes, row-major with the top row first and no padding, named `render.raw` or `render-<id>.raw` with `imageMimeTypes.raw` (`application/octet-stream`). It can be set per view, so a plan can mix raw frames with encoded views, and `quality` is ignored for it as for PNG. Every `RenderedImageFile` now carries the `width` and `height` the request resolved to.

  Rename the public API (breaking, under the prerelease policy, with no aliases kept). `renderGlbToImage` and `renderGlbToImages` are `renderImage` and `renderImages`; synthesized filenames are `render.<format>` and `render-<id>.<format>` instead of `thumbnail.*`; the `createRenderImageOptions` and `createRenderImagesOptions` helpers are deleted in favour of `{ … } as const satisfies RenderImageOptions` and `{ … } as const satisfies RenderImagesOptions`. `includeLabel` is deleted — setting `label` is what draws it, per view in a batch — and `includeAxes` and `includeScale` are `axes` and `scaleBar`. Rendered bytes are unchanged by any rename.

  Change the native addon and wasm module contracts (breaking for direct consumers of those artifacts). Render entries are named `renderImage`/`renderImages` and `render_image`/`render_images`, return Promises (the addon renders on the libuv thread pool), take `axes`/`scaleBar`/`label`/`timings`/`format: "raw"` on the wire, and require `format` — the render core's `"png"` fallback is deleted, so a request naming no format fails with `parse: format is required`. The benchmark entry points (`benchCodecs`, `benchMultiView`, `codecConformance` and their wasm equivalents) move behind a default-off `bench` cargo feature and are no longer in any published artifact; the wasm module also drops `describe_adapter`. The shipped wasm shrinks by about 62 KB raw overall.

  Gate codec bytes between artifacts. The vendored image-webp update that added lossy encoding had also dropped this fork's deterministic Huffman tie-break, so lossless WebP bytes differed between the native addon and the wasm module. The tie-break is restored — lossless WebP bytes change once more, and the two artifacts agree again — and both the render core's suite and the three-browser suite now assert against one committed fingerprint table, which also gains a lossy-WebP entry per fixture. PNG, JPEG, and every rendered pixel are unchanged.

- Publish native addons for sixteen targets. Alongside the existing `nanoraster-darwin-arm64`, `nanoraster-linux-x64-gnu`, and `nanoraster-win32-x64-msvc`, the root package now declares `nanoraster-darwin-x64`, `nanoraster-win32-arm64-msvc`, `nanoraster-win32-ia32-msvc`, `nanoraster-linux-arm64-gnu`, `nanoraster-linux-arm-gnueabihf`, `nanoraster-linux-ppc64-gnu` (little-endian), `nanoraster-linux-s390x-gnu`, `nanoraster-linux-x64-musl`, `nanoraster-linux-arm64-musl`, `nanoraster-linux-arm-musleabihf`, `nanoraster-freebsd-x64`, and the experimental `nanoraster-android-arm64` and `nanoraster-android-arm-eabi` as optional dependencies, so `npm install nanoraster` installs exactly one matching addon on each of those hosts. ([#40](https://github.com/taucad/nanoraster/pull/40))

  Platform selection moves to the NAPI-RS generated loader (including musl detection and the optional `NAPI_RS_ENFORCE_VERSION_CHECK`), and every platform package is built, inspected, and published with npm provenance from the same CI run as the root.

  Add a `node` export condition. Node.js, Bun, and server bundlers resolve `dist/index.node.mjs`, which loads the native addon; every other environment resolves the wasm-only `dist/index.mjs`, whose import graph contains no Node.js builtins, so browser bundlers never see the native loader. `RenderError` raised for an unavailable addon now carries the loader's full `cause` chain.

  Lower the Node.js floor to 22.13.0. Node 24 and later ship no official Linux armv7 or Windows x86 binaries, so those two targets are supported through Node 22's lifetime; every other target is tested on Node 22.13.0 and 26.

- Add lossy WebP encoding. `quality: 1` — the WebP default — stays lossless, and any lower value encodes lossy VP8 with a losslessly coded alpha channel, following Chrome's canvas `toBlob` semantics. An explicit `quality` below 1 on a WebP request changes its output from lossless to lossy, and lossless bytes differ slightly from earlier releases after the vendored encoder update. ([#28](https://github.com/taucad/nanoraster/pull/28))

### 🩹 Fixes

- Credit only people in the changelog's Thank You section, leaving the release bot, Dependabot and coding assistants to the commit trailers that record them. ([#32](https://github.com/taucad/nanoraster/pull/32))
- Point the README's quick start at the tutorial and guides rather than back at itself, and keep the dead-link checker's decoded targets inside the exported site. ([5039161](https://github.com/taucad/nanoraster/commit/5039161))
- Assert worktree cleanliness when release preparation starts rather than after the quality gate has regenerated committed artifacts, so the automated release pull request can generate in CI. ([a39d388](https://github.com/taucad/nanoraster/commit/a39d388))
- Maintain the release pull request automatically: `release-pr.yml` regenerates `release/next` from pending Version Plans on every push to `main`, and `release:prepare` gains a `--from-plans` mode that derives the version the plans dictate. ([20be631](https://github.com/taucad/nanoraster/commit/20be631))
- Gate a release on one quality run over the committed tree. `release:prepare` runs the gate itself instead of handing it to nx as `preVersionCommand`, which nx executes on every `releaseVersion` call — twice per preparation, the second time over a tree the first has already regenerated — and runs with piped stdio, reporting only the child's stderr, so a gate that reports findings on stdout failed the release with nothing printed. The two targets that scan the whole tree, `check:dead-code` and `format`, now wait for `build` rather than reading files while it rewrites them. ([#45](https://github.com/taucad/nanoraster/pull/45))
- Verify published provenance against the workflow run that minted it rather than the current retry attempt, so re-running the release verification after a transient registry failure can succeed. ([#27](https://github.com/taucad/nanoraster/pull/27))
- Raise musl's process-wide default thread stack to 8 MiB before requesting an adapter, so a software Vulkan render on Alpine survives shader compilation. Mesa's lavapipe creates its shader-compilation thread with default attributes, and LLVM 22 code generation for AArch64 overruns musl's 128 KiB default; the process default now matches the size glibc gives the same thread. ([#40](https://github.com/taucad/nanoraster/pull/40))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.3.0 (2026-08-19)

### 🚀 Features

- Retune the studio preset (ACES tone map, diffuse environment irradiance, warmer rig) to match the Tau viewer, and add a `lighting` option: the `'studio'` preset or a custom rig of up to 8 directional lights with ambient, environment, space, and exposure. Every default render changes appearance. ([#23](https://github.com/taucad/nanoraster/pull/23))
- Inline the option literal unions at their property sites. `RenderImageFormat`, `RenderUpAxis` and `RenderProjection` are no longer exported: `format`, `up` and `projection` now read as `'png' | 'webp' | 'jpeg' | 'jpg'`, `'x' | 'y' | 'z'` and `'perspective' | 'orthographic'` in editors, in the generated type tables and in the reference. Code that named an alias should name the literal union instead; every object type and `RenderFailureCode` keep their exports. Breaking under the prerelease policy documented in the README section "Versioning and stability". ([5497050](https://github.com/taucad/nanoraster/commit/5497050))

### 🩹 Fixes

- Publish complete field documentation for public render options, image results, and typed errors. ([#17](https://github.com/taucad/nanoraster/pull/17))

### ❤️ Thank You

- Claude Fable 5
- Richard Fontein @rifont

## 0.2.0 (2026-08-15)

### 🚀 Features

- Add factor-only glTF metallic-roughness PBR rendering. ([#8](https://github.com/taucad/nanoraster/pull/8))

### ❤️ Thank You

- Richard Fontein @rifont

## 0.1.0 (2026-08-15)

### 🚀 Features

- Publish the initial nanoraster package with WebGPU wasm and native Node artifacts for macOS arm64, Linux x64 glibc, and Windows x64 MSVC. ([#14](https://github.com/taucad/nanoraster/pull/14))

### ❤️ Thank You

- Richard Fontein @rifont

# Changelog

All notable changes to nanoraster are recorded here.

## Unreleased

- Extract the renderer into its standalone package.
- Replace orbit angles with fitted and fixed Cartesian cameras, configurable
  field of view and zoom, and a flat 3-pixel output-space line width.
- Add surface and authored-line switches, exact primitive selection,
  deterministic multi-plane sections, caller-world camera/plane/world-light
  coordinates, and expanded timing and resource evidence.
- Consume validated `EXT_mesh_manifold` topology for deterministic section
  caps.
- Close valid section cuts through paired halfedges. A true cut ring that
  collapses below the fixed-point quantum now fails with the named diagnostic
  prefix `sections: cap:`, naming the collapse below three quantized points,
  instead of returning an empty cap.
- Build browser artifacts with Rust 1.98, wasm-pack 0.15, and exact-pinned
  Binaryen 132.
- Export `directionFromOrbit` and `orbitFromDirection` beside the
  `RenderOrbit` angle type. The pair converts between a fitted camera's
  Cartesian `direction` and azimuth and elevation in degrees, resolving its
  axes from the world the request declares, and each inverts the other exactly.
  Azimuth is zero on `world.forward` and positive toward the viewer's right;
  elevation is measured above the world horizontal plane, and at its poles
  azimuth is reported as zero.
- Measure the default fitted camera in the declared caller world: 45 degrees of
  azimuth and 30 degrees of elevation in every world, with the default screen
  `up` the declared `world.up`. The fixed vector it replaces was those angles
  only for a +Y-up caller; a +Z-up caller was framed from about 37.8 degrees of
  elevation instead. Renders in the glTF default world are byte-identical.
- Raise the section-plane limit from six to eight. `renderImageMaxSections` is
  `8`, and a request carrying seven or eight planes renders instead of failing
  validation.
- Build the WebAssembly render core at full optimization. The size override it
  carried cost about 6.4 ms of render time; dropping it recovers that time for
  about 54 KB more brotli-compressed wasm, with byte-identical output at either
  optimization level. A render-time gate in continuous integration holds the
  recovered speed.
