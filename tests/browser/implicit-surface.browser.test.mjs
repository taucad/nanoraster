// The implicit-surface input through the published wasm in a browser: the
// browser's own WGSL compiler checks the caller's source inside an error
// scope, before any frame, so a bad source is a typed `shader` failure and the
// next good source still draws.
import { expect, test } from 'vitest';
import { createRenderer, RenderError, renderImage } from 'nanoraster';
import thinShell from '../fixtures/thin-shell.wgsl?raw';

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

test('a step into a thin wall is bisected onto its surface in both passes', async () => {
  const shell = { wgsl: thinShell, bounds: { min: [-6, -4, -16], max: [6, 4, 17] } };
  const view = {
    width: 64,
    height: 128,
    format: 'raw',
    lines: false,
    camera: {
      framing: 'fixed',
      position: [0, -80, 8],
      target: [0, 0, 0],
      up: [0, 0, 1],
      projection: { kind: 'perspective', verticalFieldOfView: 26 },
    },
  };
  // The fixture's material is red where a hit lies inside the solid.
  const insideTheWall = (image) => {
    let count = 0;
    for (let offset = 0; offset < image.bytes.length; offset += 4) {
      const [r, g, , a] = image.bytes.subarray(offset, offset + 4);
      count += a === 255 && r > g + 16 ? 1 : 0;
    }
    return count;
  };
  const bisected = await renderImage({ implicit: shell }, view);
  const landed = await renderImage({ implicit: { ...shell, march: { bisections: 0 } } }, view);
  expect(insideTheWall(bisected)).toBe(0);
  expect(insideTheWall(landed)).toBeGreaterThan(50);
});
