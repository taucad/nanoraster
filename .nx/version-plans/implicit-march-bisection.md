---
nanoraster: minor
---

Place implicit-surface hits on the surface. A step that lands past the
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
