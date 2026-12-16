// The implicit-surface input through the published wasm in a browser: the
// browser's own WGSL compiler checks the caller's source inside an error
// scope, before any frame, so a bad source is a typed `shader` failure and the
// next good source still draws.
import { expect, test } from 'vitest';
import { createRenderer, RenderError, renderImage } from 'nanoraster';

const bounds = { min: [-1, -1, -1], max: [1, 1, 1] };
const options = {
  width: 128,
  height: 128,
  format: 'raw',
  camera: {
    framing: 'fixed',
    position: [0, 0, 3],
    target: [0, 0, 0],
    up: [0, 1, 0],
    projection: { kind: 'orthographic', verticalSpan: 2 },
  },
  ao: { intensity: 0 },
};
const sphere = `fn sdf(p: vec3f) -> f32 { return length(p) - 0.6; }
struct Paint { color: vec3f, roughness: f32, metallic: f32 }
fn material(p: vec3f) -> Paint {
  let tint = textureSampleLevel(nr_image_2d_0, nr_image_sampler_0, vec2f(0.5), 0.0).rgb;
  return Paint(select(vec3f(0.9, 0.05, 0.05), tint, p.x > 0.0), 0.6, 0.0);
}`;
const images = [
  { dimension: '2d', format: 'rgba8unorm', size: [1, 1], texels: new Uint8Array([10, 10, 230, 255]) },
];

const pixel = (image, x, y) => {
  const offset = (y * image.width + x) * 4;
  return [...image.bytes.subarray(offset, offset + 4)];
};

test('an implicit surface draws with its material, image and section cap', async () => {
  const image = await renderImage({ implicit: { wgsl: sphere, bounds, images } }, options);
  const [lr, lg, lb, la] = pixel(image, 44, 64);
  const [rr, rg, rb, ra] = pixel(image, 84, 64);
  expect(la).toBe(255);
  expect(lr).toBeGreaterThan(lb + 64);
  expect(ra).toBe(255);
  expect(rb).toBeGreaterThan(rr + 64);
  expect(pixel(image, 2, 2)[3]).toBe(0);
  const capped = await renderImage(
    { implicit: { wgsl: sphere, bounds, images } },
    { ...options, sections: { planes: [{ point: [0, 0, 0], normal: [0, 0, -1] }] } },
  );
  expect(capped.bytes).not.toEqual(image.bytes);
  expect(pixel(capped, 64, 64)[3]).toBe(255);
  void lg;
  void rg;
});

test('a source the browser cannot compile is a shader failure before any frame', async () => {
  const renderer = await createRenderer();
  try {
    const failure = await renderer
      .renderImage({ implicit: { wgsl: 'fn sdf(p: vec3f) -> f32 { return missing; }', bounds } }, options)
      .catch((error) => error);
    expect(failure).toBeInstanceOf(RenderError);
    expect(failure.code).toBe('shader');
    const good = await renderer.renderImage({ implicit: { wgsl: sphere, bounds, images } }, options);
    expect(pixel(good, 64, 64)[3]).toBe(255);
  } finally {
    renderer.dispose();
  }
});
