---
nanoraster: minor
---

Render implicit surfaces. Every render entry point now takes a `RenderSource`:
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
