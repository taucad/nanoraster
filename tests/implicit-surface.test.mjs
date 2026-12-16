// An implicit surface through the addon on this host's adapter: the source's
// material colours the surface and its section cap, images reach the source
// under their fixed names, a source that does not compile is a typed `shader`
// failure before any frame, and the renderer is unharmed by it.
import { createRenderer, RenderError, renderImage } from '#index.node.js';
import { expect, test } from 'vitest';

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
const material = `
struct Paint { color: vec3f, roughness: f32, metallic: f32 }
fn material(p: vec3f) -> Paint {
  return Paint(select(vec3f(0.9, 0.05, 0.05), vec3f(0.05, 0.05, 0.9), p.x > 0.0), 0.6, 0.0);
}`;
const sphere = `fn sdf(p: vec3f) -> f32 { return length(p) - 0.6; }${material}`;

const pixel = (image, x, y) => {
  const offset = (y * image.width + x) * 4;
  return [...image.bytes.subarray(offset, offset + 4)];
};
const reddish = ([r, g, b, a]) => a === 255 && r > 2 * b && r > 2 * g;
const bluish = ([r, g, b, a]) => a === 255 && b > 2 * r && b > 2 * g;
const greenish = ([r, g, b, a]) => a === 255 && g > r + 64 && g > b + 64;

test('the source material colours each side of the surface and wins over the option', async () => {
  const image = await renderImage(
    { implicit: { wgsl: sphere, bounds, material: { color: [0, 1, 0] } } },
    options,
  );
  expect(pixel(image, 64, 64)[3]).toBe(255);
  expect(reddish(pixel(image, 44, 64)), 'left half red').toBe(true);
  expect(bluish(pixel(image, 84, 64)), 'right half blue').toBe(true);
  expect(pixel(image, 2, 2)[3], 'outside the sphere is background').toBe(0);
});

test('the option material shades a source without one', async () => {
  const image = await renderImage(
    {
      implicit: {
        wgsl: 'fn sdf(p: vec3f) -> f32 { return length(p) - 0.6; }',
        bounds,
        material: { color: [0.05, 0.9, 0.05] },
      },
    },
    options,
  );
  expect(greenish(pixel(image, 50, 64)), String(pixel(image, 50, 64))).toBe(true);
});

test('a section plane opens the surface and caps it in the material colour', async () => {
  const sections = { planes: [{ point: [0, 0, 0], normal: [0, 0, -1] }] };
  const capped = await renderImage({ implicit: { wgsl: sphere, bounds } }, { ...options, sections });
  const whole = await renderImage({ implicit: { wgsl: sphere, bounds } }, options);
  expect(capped.bytes).not.toEqual(whole.bytes);
  // The cap faces the camera unlit: each half keeps its own colour.
  expect(reddish(pixel(capped, 44, 64))).toBe(true);
  expect(bluish(pixel(capped, 84, 64))).toBe(true);
  // The cut sphere still covers its full disc, now as a flat cap.
  expect(pixel(capped, 64, 64)[3]).toBe(255);
});

test('images reach the source under their fixed names', async () => {
  // A 1 x 1 2D image colours the surface; a 3D image scales the radius.
  const wgsl = `
fn sdf(p: vec3f) -> f32 {
  let scale = textureLoad(nr_image_3d_1, vec3i(0), 0).r;
  return length(p) - 0.8 * scale;
}
struct Paint { color: vec3f, roughness: f32, metallic: f32 }
fn material(p: vec3f) -> Paint {
  return Paint(textureSampleLevel(nr_image_2d_0, nr_image_sampler_0, vec2f(0.5), 0.0).rgb, 0.6, 0.0);
}`;
  const render = (radius) =>
    renderImage(
      {
        implicit: {
          wgsl,
          bounds,
          images: [
            {
              dimension: '2d',
              format: 'rgba8unorm',
              size: [1, 1],
              texels: new Uint8Array([20, 230, 20, 255]),
            },
            {
              dimension: '3d',
              format: 'r8unorm',
              size: [1, 1, 1],
              texels: new Uint8Array([radius]),
              filter: 'nearest',
            },
          ],
        },
      },
      options,
    );
  const large = await render(255);
  const small = await render(64);
  expect(greenish(pixel(large, 40, 64)), String(pixel(large, 40, 64))).toBe(true);
  // At 0.8 the surface reaches x = 0.85 * 64 + 64; at 0.2 it does not.
  expect(pixel(large, 100, 64)[3]).toBe(255);
  expect(pixel(small, 100, 64)[3]).toBe(0);
});

test('a source that does not compile is a shader failure, and the renderer recovers', async () => {
  const renderer = await createRenderer();
  try {
    const good = { implicit: { wgsl: sphere, bounds } };
    const before = await renderer.renderImage(good, options);
    const failure = await renderer
      .renderImage({ implicit: { wgsl: 'fn sdf(p: vec3f) -> f32 {\n  return missing;\n}', bounds } }, options)
      .catch((error) => error);
    expect(failure).toBeInstanceOf(RenderError);
    expect(failure.code).toBe('shader');
    expect(failure.message).toContain('missing');
    const unknownParameter = await renderer
      .renderImage({ implicit: { wgsl: sphere, bounds, parameters: { radius: 1 } } }, options)
      .catch((error) => error);
    expect(unknownParameter.code).toBe('shader');
    const refused = await renderer
      .renderImage({ implicit: { wgsl: `@fragment fn f() {}\n${sphere}`, bounds } }, options)
      .catch((error) => error);
    expect(refused.code).toBe('parse');
    expect((await renderer.renderImage(good, options)).bytes).toEqual(before.bytes);
  } finally {
    renderer.dispose();
  }
});

test('parameters set override constants by name', async () => {
  const wgsl = `override radius: f32 = 0.2;\nfn sdf(p: vec3f) -> f32 { return length(p) - radius; }`;
  const small = await renderImage({ implicit: { wgsl, bounds } }, options);
  const large = await renderImage({ implicit: { wgsl, bounds, parameters: { radius: 0.9 } } }, options);
  expect(pixel(small, 110, 64)[3]).toBe(0);
  expect(pixel(large, 110, 64)[3]).toBe(255);
});
