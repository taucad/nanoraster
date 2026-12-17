import { globSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';

import { describe, expect, it } from 'vitest';

const docsDir = resolve(import.meta.dirname, 'content/docs');

/** Whitespace-separated tokens, fences included: the `wc -w` figure the docs budget has always used. */
const countWords = (source: string): number => source.split(/\s+/u).filter(Boolean).length;

// Ceilings only move down. A raise is a reviewed diff that names the feature
// paying for it here; a new page needs a row before it can ship. Measured
// 2026-08-22 after the docs-slimming pass; untouched pages carry their
// measured count plus a little slack.
//
// `install.mdx` and the site ceiling were raised for the sixteen-target native
// matrix: sixteen platform-package rows in place of three, the `node` export
// condition and server-bundler externalization, and cross-platform installs
// through `supportedArchitectures`.
//
// Camera framing adds one public tagged union, three range constants, the
// fixed-camera guide, and the migration examples. These measured ceilings pay
// for that public surface; unchanged pages retain their prior ceilings.
//
// Presentation adds three option types, one limit, and two task guides. The
// API and site ceilings account only for that new public surface.
// Caller-world coordinates add the axis and world contracts to that API page.
//
// Every angle-driven demo vector is authored through `directionFromOrbit`
// rather than as a float triple, so the six raised rows below pay for the call
// and the `world` constant it takes, in fences that already existed. No prose
// was added for it.
//
// World-derived screen-up is a public rule with two documented sites: a view
// collinear with `up` names no roll, so screen-up becomes `world.forward`, or
// `world.up` along forward. `api.mdx` and `place-the-camera.mdx` each state it
// in one sentence, in place of the shorter clause that named only the
// constraint. `frame-the-model.mdx` states it and stays well inside its row.
// The standalone RGBA encoder adds its callable contract and four-field
// options table to `api.mdx`; no separate guide is needed.
// Optional AO adds one public three-field type and its usage to `api.mdx`.
// Per-view primitive selection adds its API field and the selected-batch,
// fitted-bounds, and section-exclusion rules to the API and two guides.
// Never-refused section caps add the per-source section timings type to
// `api.mdx`; the section guide trades its refusal note for the open-chain rule.
// Bounded AO and 8K output add per-invocation controls, resolution and memory
// guidance to the lighting guide, plus its API link: measured 782 / 3395 words
// and 13,635 site-wide. No unrelated page ceiling changes.
// The viewer lighting rig adds three public types and four range constants,
// each with the `###` heading api-coverage requires, a one-line summary, its
// type table and a constants row; the fields are documented in JSDoc. Measured
// 3,518 / 13,751; the lighting guide shrinks.
// The analytic environment replaces the light-card type with four public types
// (preset, analytic environment, surround, card) and the environment union's
// own summary, and two constants with five, each with its heading, summary and
// constants row: measured 3,718 / 13,963.
// The implicit-surface input adds the source union, the surface and image
// types with their rules, the `shader` failure row, two constants and the
// render signatures' new parameter to `api.mdx` (measured 4,081), and one task
// guide for the WGSL contract, images, caps and bad sources (479): 14,804.
// Its review names both image filters and the default (4,082) and states what
// one march costs beside the normal and cap work (490): 14,817.
// The march options add one public type with its heading, rules and a
// constants row to `api.mdx` (measured 4,207), and a section on thin walls and
// the march's knobs to the implicit-surface guide (608): 15,060. The guide's
// cost sentence names the search and bisection evaluations (624): 15,076.
const pageCeilings: Readonly<Record<string, number>> = {
  'api.mdx': 4_207,
  'guides/choose-visible-geometry.mdx': 373,
  'guides/render-section-views.mdx': 360,
  'guides/render-implicit-surfaces.mdx': 624,
  'guides/format-and-annotate.mdx': 830,
  'guides/frame-the-model.mdx': 620,
  'guides/handle-render-failures.mdx': 560,
  'guides/light-the-subject.mdx': 782,
  'guides/place-the-camera.mdx': 739,
  'guides/render-for-llms.mdx': 500,
  'guides/render-in-the-browser.mdx': 740,
  'guides/render-multiple-views.mdx': 677,
  'guides/reuse-the-renderer.mdx': 650,
  'guides/work-with-raw-pixels.mdx': 734,
  'how-it-works.mdx': 1_180,
  'index.mdx': 335,
  'install.mdx': 740,
  'tutorial.mdx': 696,
};
const siteCeiling = 15_076;

const pages = globSync('**/*.mdx', { cwd: docsDir })
  .toSorted()
  .map((path) => ({ path, words: countWords(readFileSync(resolve(docsDir, path), 'utf8')) }));

describe('docs word budget', () => {
  it('lists a ceiling for every page and no page that does not exist', () => {
    expect(pages.map(({ path }) => path)).toEqual(Object.keys(pageCeilings).toSorted());
  });

  it.each(pages)('keeps $path within its ceiling', ({ path, words }) => {
    expect(words).toBeLessThanOrEqual(pageCeilings[path] ?? 0);
  });

  it('keeps the site within its ceiling', () => {
    expect(pages.reduce((sum, { words }) => sum + words, 0)).toBeLessThanOrEqual(siteCeiling);
  });
});
