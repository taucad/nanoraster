import { readFile } from 'node:fs/promises';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';

const wasm = await readFile(new URL('../src/wasm/render_wasm_bg.wasm', import.meta.url));
const font = await readFile(new URL('../rust/render-core/assets/geist/Geist-Regular.ttf', import.meta.url));
const sizes = {
  raw: wasm.byteLength,
  gzip9: gzipSync(wasm, { level: 9 }).byteLength,
  brotli11: brotliCompressSync(wasm, {
    params: { [constants.BROTLI_PARAM_QUALITY]: 11 },
  }).byteLength,
};
// The docs homepage quotes these same bytes; docs-site/scripts/measure-sizes.mjs republishes them.
// Configurable-lighting build (R3/R4): raw 809,035, gzip-9 323,275, brotli-11
// 258,177 on macOS, against 794,292 / 316,050 / 252,493 for the studio-only
// build before it — +14,743 raw (+1.9%), +7,225 gzip-9 (+2.3%). That is the
// `lighting` request struct's serde monomorphisation plus the serde_json
// Value hop the custom Deserialize takes to keep field-level error messages;
// the WGSL source ships verbatim, so the uniform rig itself is ~0.6 KB of it.
// Lossy-encoder-uplift build: raw 875,874, gzip-9 350,646, brotli-11 279,276
// on macOS, against 849,970 / ~339,100 / ~270,300 for the lossy-WebP build —
// +25,904 raw (+3.0%). That is the vendored encoder's RD mode chooser
// (I16 + 4x4 B_PRED search), skip flags, and the quality/filter tables,
// plus ~0.5 KB of review-driven hardening (quality validation as an error,
// overflow-proof quantizer arithmetic).
// The lossy-WebP build before it was +40,591 raw (+5.0%) over the
// configurable-lighting build for the VP8 lossy encoder itself.
// Handles-first build (R1 inversion): raw 918,021, gzip-9 366,752, brotli-11
// 291,416 on macOS, against 875,874 / 350,646 / 279,276 for the
// lossy-encoder-uplift build — +42,147 raw (+4.8%). That is the Renderer
// class surface in wasm-bindgen (class glue, JS result objects, the
// createRenderer request struct's serde), the plan executor with its
// pipelined readback, and per-view override resolution. Pixel and byte
// output are unchanged (verified against the previous build's addon).
// Structured-AdapterInfo build (W5): raw 915,476, gzip-9 366,233, brotli-11
// 289,985 on macOS, against 918,021 / 366,752 / 291,416 for the handles-first
// build — -2,545 raw (-0.3%). The browser reads `navigator.gpu` in TypeScript
// now, so `describe_adapter` and its wasm-bindgen glue are gone from here.
// Bench-feature-gated build (W6): raw 864,783, gzip-9 347,393, brotli-11
// 278,385 on macOS, against 915,476 / 366,233 / 289,985 for the structured-
// AdapterInfo build — -50,693 raw (-5.5%). `bench_codecs`, `bench_multi_view`
// and `codec_conformance` now sit behind the default-off `bench` cargo
// feature, taking their wasm-bindgen glue, the encode-timing loop, the
// six-view comparison harness and its serde_json report building with them.
// Codec-fingerprint build: raw 867,084, gzip-9 348,810, brotli-11 278,640 on
// macOS, against 864,783 / 347,393 / 278,385 for the bench-feature-gated build
// — +2,301 raw (+0.3%) for the restored Huffman tie-break and the conformance
// table's lossy-WebP arm. Measured after the fact, from a rebuild of that
// tree: the wave landed without re-anchoring this log, which is why the next
// entry is stated against this line rather than against W6.
// Raw-output build (X1): raw 857,495, gzip-9 344,892, brotli-11 276,011 on
// macOS, against 867,084 / 348,810 / 278,640 for the codec-fingerprint build
// — -9,589 raw (-1.1%). `format: "raw"` is one identity arm in the encoder, so
// the shrink is the deleted raw-pixels entry points: the wasm-bindgen glue for
// the class method and the free function, their JS result object, and the
// core's format-free pixels request path. Rendered bytes are unchanged.
// Stable-toolchain main baseline: raw 751,233, gzip-9 307,369, brotli-11
// 249,284 on macOS with Rust 1.98.0 / LLVM 22.1.8, wasm-pack 0.15.0, and
// Binaryen 132 `-Oz`. This is the recorded main artifact before the camera,
// presentation, and topology programs below; retain it as the long-range base.
// Cartesian-camera build: raw 931,986, gzip-9 369,380, brotli-11 294,978 on
// macOS, against 857,495 / 344,892 / 276,011 for the raw-output build —
// +74,491 raw (+8.7%), +24,488 gzip-9 (+7.1%), +18,967 brotli-11 (+6.9%).
// This is the strict fitted/fixed camera request graph and its perspective,
// orthographic, clipping, and line-width render paths. No post-process pass or
// antialiasing mode was added; native and browser pixels use the existing 4x
// MSAA target. The gates below retain ~1% admission slack.
// Presentation-view build: raw 1,369,523, gzip-9 510,754, brotli-11 396,127 on
// macOS, against 931,986 / 369,380 / 294,978 for the Cartesian-camera build —
// +437,537 raw (+46.9%), +141,374 gzip-9 (+38.3%), +101,149 brotli-11 (+34.3%).
// The increase is the pinned i_triangle/i_overlay exact polygon boolean and
// triangulation path plus source selection, section cap, clipping, and shader
// code. The public facade remains below 0.5 KB Brotli; the WASM stays below
// 400 KB Brotli. Native, WASM, section degeneracy, and route gates cover the
// admitted dependency before this ratchet moves.
// Presentation base after the wide-FOV follow-ups: raw 1,253,048, gzip-9
// 473,792, brotli-11 366,020. Paired-halfedge traversal plus browser-only
// render-core size optimisation: 1,136,902 / 454,642 / 361,654 (-116,146 raw,
// -19,150 gzip-9, -4,366 brotli-11). The Brotli ceiling is the base plus the
// accepted 5 KB P0 budget.
// EXT_mesh_manifold trust-boundary validation: 1,203,046 / 474,602 / 375,135,
// against a paired P0 worktree at 1,136,364 / 454,313 / 361,588 — +66,682 raw,
// +20,289 gzip-9, +13,547 brotli-11. The Brotli ceiling enforces the accepted
// 15 KB P1 budget over that exact base.
// Rust-core closeout hardening: 1,207,761 / 481,705 / 377,159 — +4,715 raw,
// +7,103 gzip-9, +2,024 brotli-11 for bounded topology work, fail-closed shell
// ownership, lazy optional topology, and cap diagnostics. These exact measured
// values replace the former 1,270,000 raw ceiling's 5.6% slack.
// Draw-aware wireframe bias: 1,207,843 / 481,817 / 377,128 — +82 raw for
// keying the surface polygon offset on line geometry actually drawing (model
// edges enabled, or a section boundary) instead of on `options.lines` alone,
// so identical renders of line-free models stay byte-identical.
// Speed-first wasm build (Q1): 1,514,440 / 569,303 / 431,218 — +306,597 raw
// (+25.4%), +87,486 gzip-9 (+18.2%), +54,090 brotli-11 (+14.3%). This entry
// moves the ratchet the wrong way on purpose. `130ce4e` had added
// `--config profile.release.package.render-core.opt-level="z"` to
// `scripts/build-wasm.mjs` on the premise that only optional presentation
// control flow would shrink; the premise was false. Codec generics
// monomorphise into `render-core`, per-crate opt-level overrides do not fully
// apply under fat LTO, and the flag cost 2.4x on lossless-WebP encode and
// about 6.4 ms on the hero render for output that stayed byte-identical —
// which is why every correctness gate here passed it. `rust/Cargo.toml:10-12`
// had already recorded the same measurement for the profile as a whole. The
// flag is gone; these are the O3 bytes, and `scripts/check-wasm-speed.mjs`
// now gates the encode cost this ratchet cannot see.
// Of the increase, 805 raw / 354 brotli-11 is not the opt level: it is the
// section-plane array growing six to eight vec4s (Q6) and the default fit
// direction resolving from a world-relative orbit (D4). An O3 build of the
// tree before those two measured 1,513,635 raw / 430,864 brotli-11.
// Coverage-gate restructures: 1,515,486 / 569,364 / 431,345 — +1,046 raw,
// +61 gzip-9, +127 brotli-11 for making the fail-closed ceilings and ray
// guards in `section.rs`/`glb.rs` reachable by tests (merged work-ceiling
// accumulator, extracted `ray_crosses_triangle`, explicit accessor-total
// bound) with behaviour pinned verbatim by the new tests.
// Selection-aware wireframe bias: 1,516,379 / 570,052 / 431,779 — +893 raw for
// finishing the "draw-aware wireframe bias" entry above. That predicate keyed
// the surface polygon offset on any uploaded line geometry, which
// `visiblePrimitives` can exclude from the draw entirely; it now walks the
// instances and asks `primitive_selected`, exactly as the line pass does, so a
// selection that excludes every line primitive renders through the same
// unbiased pipeline as `lines: false`. Only `raw` moves: the compressed
// figures land inside their existing 0.5% compressor allowance.
// World-derived screen-up: 1,516,438 / 570,186 / 432,160 — +59 raw for
// resolving an `up` collinear with the view direction to a declared world axis
// (`world.forward`, or `world.up` for a view along it) in place of the parse
// error that rejected the pair. Two comparisons and a rotate of the declared
// basis; the compressed figures land inside their 0.5% compressor allowance.
// Standalone RGBA WebP encoder: 1,518,122 raw — +1,684 for exposing the
// existing WebP codec without renderer initialization.
// Physical-material build: 1,949,963 / 728,947 / 554,048 on Rust 1.98.0,
// Binaryen 132 and Node 26.8.1 — +431,841 raw (+28.4%), +159,583 gzip-9
// (+28.0%), +122,703 brotli-11 (+28.4%) over the preceding admission.
// This explicitly admits embedded PNG/JPEG decoding, bounded texture mip
// storage, the eleven ratified material extensions, HDR transmission and
// the final tone-map pass. Unused texture paths specialize out at pipeline
// creation; production WASM still excludes the benchmark surface.
// CI Node 26.10.0 measures 1,949,942 / 734,679 / 554,017 for the same
// source. Admit its observed gzip result without widening the compressor
// tolerance or the raw ceiling. Fixed-array iteration subsequently reduces
// the local artifact to 1,949,811 / 728,853 / 554,057.
// Room IBL + DFG + transmission mips/edges: 2,255,592 / 1,022,509 / 846,022
// locally; CI Node 26.10.0 measured 2,255,566 / 1,029,292 / 845,682.
// The embedded room costs 290,487 bytes. Reusing Cursor<&[u8]> avoids a second
// PNG decoder monomorphization (168,088 raw bytes in the first candidate).
// v8 benchmark identity records the intentional lighting/output change.
// Optional full-resolution AO: 2,342,643 / 1,095,564 / 916,905 locally on
// Node 26.8.1. The +87,051 raw bytes include the 65,536-byte N8AO blue-noise
// texture and the separate depth/estimator/denoiser shader. The gzip ceiling
// also carries the 6,840-byte compressor spread observed on the preceding
// byte-identical CI Node 26.10 artifact; the 0.5% tolerance below is unchanged.
// Bounded emissive HDR and cached sRGB mip decoding: 2,342,824 / 1,095,823 /
// 916,737 locally on Rust 1.98.0 and Node 26.8.1. CI's macOS artifact was
// 2,342,808 raw; the exact raw gate admits the larger measured build. The
// gzip ceiling retains the measured 6,840-byte compressor spread above.
// Scale-free and thin-feature AO normals add 303 raw bytes over the updated
// material baseline: 2,342,824 -> 2,343,127 raw, 1,095,971 gzip-9 and
// 916,657 Brotli-11 locally on Rust 1.98.0 and Node 26.8.1; the CI macOS
// artifact was 2,343,120 raw.
// Rust dependency refresh (#72): 2,346,352 / 1,104,086 / 917,085 locally on
// Rust 1.98.0 and Node 24.10.0 — +3,225 raw over 2,343,127, measured by
// reverting one group at a time: wasm-bindgen 0.2.128 with the wgpu 30.0.1 it
// requires +1,782, jpeg-encoder 0.7.1 +1,491, and the other thirteen crates
// -48. The compressed figures stay inside their 0.5% compressor allowance.
// Explicit destruction of retired render targets: 2,347,452 / 1,104,466 /
// 917,602 locally on Rust 1.98.0 and Node 24.10.0 — +1,100 raw for the target
// set's drop destroying its textures and a shared readback handle destroying
// its buffer, which wgpu's WebGPU backend otherwise leaves to the JS garbage
// collector.
// Large-backed-accessor capture: 2,348,238 / 1,097,244 / 918,096 on Rust
// 1.98.0 and Node 26.8.1. The +786 raw bytes replace fixed accessor-count
// ceilings with decoded GPU-buffer checks and explicit malformed-data errors;
// compressed sizes remain inside the existing compressor allowances.
// Per-view primitive selection: 2,349,299 / 1,098,682 / 918,071 on the same
// toolchain. +1,061 raw bytes carry the per-view reference list through
// request resolution and validation; compressed sizes stay within allowance.
// Implicit flat normals: 2,352,093 / 1,106,832 / 918,865 on Rust 1.98.0 and
// Node 24.10.0, against 2,349,299 for main rebuilt on the same host. +2,794
// raw bytes de-index TRIANGLES primitives without NORMAL, synthesise face
// normals, and keep the indexed POSITION copy that manifold sections slice.
// Specular color conformance: 2,352,097 / 1,099,321 / 918,546 on Rust1.98.0,
// Binaryen132 and Node26.8.1; same-host main is 2,352,093 / 1,099,304 / 918,865.
// The four raw bytes admit the finite-f32 upper bound for specular color;
// shaders and compressed allowances are unchanged.
// Never-refused section caps: 2,403,428 / 1,129,559 / 934,105 on Rust 1.98.0,
// Binaryen 132 and Node 24.20.0, against 2,351,372 / 1,106,786 / 919,499 for
// main rebuilt on the same host (+52,056 raw). The bytes are the direct
// triangle slice and loop/chain split for uncertified sources, the open-chain
// stroke, per-primitive section timings, and the linear-time admission
// (counting-sorted half-edges, flat vertex-link tables, bucketed component
// edges, a swept overlap broad phase). Each ceiling adds main's measured
// host-to-ceiling offset to the branch figure.
// Conditional target/readback storage, bounded AO and 8K admission: same-host
// e1fd0d1 baseline 2,402,844 / 1,121,819 / 933,624; candidate 2,410,465 /
// 1,123,918 / 936,253 (Rust 1.98.0, Binaryen 132, Node 26.8.1). The +7,621
// raw bytes include native-depth AO reconstruction and resolution-aware filtering;
// native-only opt-in profiling is absent from WASM. Preserve the existing
// host-to-ceiling offsets and compressor tolerance, adding only measured deltas.
// Specialized position visitors: same-host 9faf078 2,410,465 / 1,123,918 /
// 936,253; candidate 2,413,094 / 1,124,902 / 937,578. Monomorphizing the
// fitted-camera loops adds 2,629 raw / 984 gzip-9 / 1,325 Brotli-11 bytes.
// Preserve existing headroom; no new percentage allowance.
// Rust 1.99.1 / LLVM 23.1.1 upgrade, same locked dependencies and O3/fat-LTO
// profile: 2,413,094 / 1,124,902 / 937,578 before; 2,419,376 / 1,126,757 /
// 940,325 after on Node 26.8.1 / Binaryen 132. Add only the measured compiler
// delta (+6,282 / +1,855 / +2,747), retaining existing headroom and tolerance.
// Unique camera-index planning (Rust 1.99.1): raw 2,422,162, gzip-9 1,128,189,
// Brotli-11 941,309, measured 2026-10-25 against 2,420,354 / 1,127,505 /
// 940,752. The +1,808 raw bytes are the request-scoped index list construction
// and traversal; no dependency/profile/API change. Preserve the prior 331-byte
// raw headroom; compressed outputs remain within their existing allowances.
// Reuse unique indices for annotation fitting (Rust 1.99.1): same-host raw
// 2,422,430 -> 2,422,511 (+81), gzip-9 1,128,323 and Brotli-11 941,364.
// The existing request-scoped list replaces repeated draw-index projections;
// native and WASM output remains exact. Admit only the measured raw delta,
// preserving 63 bytes of headroom and the existing compressed allowances.
// Exact-order orthographic XYZ extents (Rust 1.99.1): same-host raw
// 2,422,511 -> 2,422,626 (+115), gzip-9 1,128,366, Brotli-11 941,181.
// Native and WASM images remain exact; paired native orthographic workloads
// improve without new allocations. Admit the measured raw delta only,
// preserving 63 bytes of headroom and the existing compressed allowances.
// Browser transient-attachment capability probing (Rust 1.99.1): same-host
// 2,422,621 -> 2,425,681 (+3,060), gzip-9 1,129,478, Brotli-11 942,226.
// Scoped per-device validation preserves ordinary storage on rejection; exact
// browser output and reduced GPU-process footprint qualify the added code.
// Admit only that measured delta; retain 68 raw bytes and compressed allowances.
// Browser absent-clearcoat specialization (Rust 1.99.1): raw 2,426,023
// (+342), gzip-9 1,129,664 (+186), Brotli-11 943,022 (+796). Admit only
// measured raw/Brotli growth, retaining existing headroom/tolerance. Native
// keeps the full shader to preserve exact sheen quantization.
// Opaque-background readback (Rust 1.99.1): raw 2,426,292 (+269),
// gzip-9 1,129,881 (+217), Brotli-11 943,050 (+28). A per-view boolean
// avoids a redundant full-image alpha scan. Admit the measured deltas only;
// retain the existing raw headroom and compressor tolerances.
// Grouped absent anisotropy/sheen with software-adapter fallback (Rust 1.99.1): raw
// 2,426,240 -> 2,427,493 (+1,253). Preserve the existing 120-byte headroom
// and compressed allowances; this admits only the measured raw delta.
// Node 26.12.1 gzip emits 1,137,170 bytes for the exact local WASM that
// Node 26.8.1 compresses to 1,129,423; raw 2,425,821 and brotli 943,091
// are identical. CI's Linux artifact measures 2,425,745 / 1,137,162 /
// 942,622. Admit the observed compressor change only: raw/brotli ceilings
// and the existing 0.5% compressed allowance remain unchanged.
// Viewer-matched GTAO with denoise and guided upsample, plus `lineColor`
// (Rust 1.99.1): CI's Linux artifact measures 2,433,591 / 1,138,864 / 944,281
// against 2,425,745 / 1,137,162 / 942,622 on main (+7,846 / +1,702 / +1,659).
// The three AO passes replace the hemisphere estimator. Admit the measured raw
// and Brotli deltas only, retaining the 120-byte raw headroom.
// GTAO controls, `toneMapping` and mesh-normal AO (Rust 1.99.1, 2026-11-04):
// local raw 2,432,898 -> 2,441,746 (+8,848), gzip-9 1,138,912 -> 1,142,760
// (+3,848), Brotli-11 943,800 -> 946,943 (+3,143). Admit the measured raw and
// Brotli deltas only; the gzip ceiling and compressor allowances are unchanged.
// Headlamp, light cards and the GGX card prefilter (Rust 1.99.1, 2026-11-04):
// local raw 2,441,746 -> 2,470,040 (+28,294), gzip-9 1,142,760 -> 1,154,521
// (+11,761), Brotli-11 946,943 -> 953,592 (+6,649). Admit the measured raw and
// Brotli deltas, and the gzip delta too: the gzip ceiling's 0.5% allowance no
// longer covers the build. Compressor allowances are unchanged.
// Unused N8AO blue-noise texture removed (Rust 1.99.1, Node 24.22.1,
// 2026-11-04): same-host 2b47c47 2,470,040 / 1,154,521 / 953,592 ->
// 2,403,892 / 1,087,523 / 888,068 (-66,148 / -66,998 / -65,524). GTAO uses
// magic-square noise, so the 65,536-byte texture and its binding were dead.
// Lower every limit by exactly the measured delta: the compressed ceilings
// move so that ceiling plus allowance drops by it, keeping existing headroom.
// Viewer FXAA surfaces and analytic edges (Rust 1.99.1, Node 24.22.1,
// 2026-11-05): same-host 6d25720 demo build 2,403,890 / 1,087,523 / 888,465
// -> 2,410,810 / 1,090,162 / 890,464 (+6,920 / +2,639 / +1,999). The bytes are
// the FXAA 3.11 and linear-light output passes, square-pixel edge coverage and
// the display-HDR target, net of the deleted 4x MSAA targets. Admit exactly
// the measured deltas; headroom and compressor allowances are unchanged.
// sRGB background blend (Rust 1.99.1, Node 24.22.1, 2026-11-05): same-host
// 2886032 demo build 2,410,810 / 1,090,162 / 890,464 -> 2,411,949 /
// 1,090,522 / 890,797 (+1,139 / +360 / +333). The bytes are the output pass's
// sRGB encode and its encoded-domain blend, as the viewer's page composites
// its canvas. Admit exactly the measured deltas; headroom and compressor
// allowances are unchanged.
// XeGTAO smooth distance falloff in place of the thickness slab, outlier trim
// deleted (Rust 1.99.1, Node 24.10.0, 2026-11-18): same-host demo build
// 2,411,949 / 1,090,522 / 890,797 -> 2,413,223 / 1,091,018 / 890,639
// (+1,274 / +496 / -158). Admit exactly the raw and gzip deltas; Brotli shrank,
// so its ceiling stays. Headroom and compressor allowances are unchanged.
// Analytic environment in place of placed light cards (Rust 1.99.1, Node
// 22.23.5, 2026-12-11): same-host main 411192f 2,412,439 / 1,091,025 /
// 890,892 -> 2,421,979 / 1,094,057 / 892,832 (+9,540 / +3,032 / +1,940). The
// bytes are the strict request types and validation for presets, the surround
// and angular cards, the card frame resolution and the surround and
// rounded-rectangle evaluator in the prefilter shader. Admit exactly the
// measured deltas; headroom and compressor allowances are unchanged.
// serde 1.0.230 and serde_json 1.0.157 for RUSTSEC-2026-0649, -0650 and -0659
// and the yanked serde 1.0.229 (Rust 1.99.1, Node 22.23.5, 2026-12-11): the
// same source measures 2,421,979 / 1,094,057 / 892,832 -> 2,426,381 /
// 1,095,832 / 894,136 (+4,402 / +1,775 / +1,304). Admit exactly the measured
// deltas; headroom and compressor allowances are unchanged.
// Light-source emission target, AO lift and BloomNode glow (Rust 1.99.1,
// Node 22.23.5, 2026-12-11): same-host main 5caf1e1 2,426,216 / 1,095,737 /
// 894,276 -> 2,451,678 / 1,105,778 / 902,439 (+25,462 / +10,041 / +8,163).
// The bytes are the emitters and bloom request types and validation, the
// emission and glow entry points and mesh-target variants, the section-cap
// mask, the bloom shader module and its five-level pass chain. Admit exactly
// the measured deltas; headroom and compressor allowances are unchanged.
// Point and spot lights and lights derived from light sources (Rust 1.99.1,
// Node 22.23.5, 2026-12-11): same-host main c325ea1 2,451,678 / 1,105,778 /
// 902,439 -> 2,476,495 / 1,112,607 / 908,880 (+24,817 / +6,829 / +6,441).
// The bytes are the tagged light request and its validation, the emitter-light
// request, the derivation and the shader's point and spot light terms. Admit
// exactly the measured deltas; headroom and compressor allowances are
// unchanged.
// Gradient background (Rust 1.99.1, Node 22.23.5, 2026-12-11): same-host main
// 8f0869d 2,476,495 / 1,112,607 / 908,880 -> 2,498,681 / 1,123,569 / 915,506
// (+22,186 / +10,962 / +6,626). The bytes are the background union's request
// types and validation, the gradient uniform and the scene-output shader
// module with its pipeline variants. Admit exactly the measured deltas;
// headroom and compressor allowances are unchanged.
// Ground (Rust 1.99.1, Node 22.23.5, 2026-12-11): same-host main 68454fc
// 2,499,040 / 1,123,932 / 915,384 -> 2,579,710 / 1,152,377 / 937,152
// (+80,670 / +28,445 / +21,768). The bytes are the ground request types and
// validation, the caster merge and simplification, the bake's projection, seam
// and blur pipelines with their shader module, and the floor composite in the
// scene-output shader. Admit exactly the measured deltas; headroom and
// compressor allowances are unchanged.
// Opaque backdrop under the surfaces (Rust 1.99.1, Node 22.23.5, 2026-12-11):
// same-host main 7a9cd59 2,579,710 / 1,152,377 / 937,152 -> 2,583,548 /
// 1,153,924 / 938,301 (+3,838 / +1,547 / +1,149). The bytes are the backdrop
// and backdrop-glow entry points and their blended pipeline variants. Admit
// exactly the measured deltas; headroom and compressor allowances are
// unchanged.
// Floor drawn over the frame after the edges (Rust 1.99.1, Node 22.23.5,
// 2026-12-11): same-host main 6e96681 2,583,548 / 1,153,924 / 937,808 ->
// 2,586,739 / 1,154,615 / 938,236 (+3,191 / +691 / +428). The bytes are the
// depth-tested floor and pool entry points and their pipelines. Admit exactly
// the measured deltas; headroom and compressor allowances are unchanged.
// Unused material layers compiled out (Rust 1.99.1, Node 22.23.5, 2026-12-12):
// same-host main 4fb748d 2,586,835 / 1,154,614 / 938,462 -> 2,587,791 /
// 1,154,009 / 938,830 (+956 / -605 / +368). The bytes are the transmission and
// iridescence override constants and the lazily compiled surface pipelines.
// Admit exactly the measured growth (raw and brotli-11); gzip-9 shrank and
// keeps its ceiling. Headroom and compressor allowances are unchanged.
// Implicit-surface input (Rust 1.99.1, Node 22.23.5, 2026-12-16): same-host
// main 5b180ae 2,587,814 / 1,154,027 / 938,696 -> 2,654,680 / 1,179,526 /
// 956,252 (+66,866 / +25,499 / +17,556). The bytes are the implicit request
// types and validation, the WGSL token scan, the image upload and placeholder
// group, the error-scoped pipeline preparation, the cap pipeline, and the
// static implicit shader text (which now shares `lighting.wgsl`). Admit
// exactly the measured deltas; headroom and compressor allowances are
// unchanged.
// Implicit-surface review fixes (same host): 2,654,680 / 1,179,526 / 956,252
// -> 2,659,639 / 1,181,334 / 958,248 (+4,959 / +1,808 / +1,996): the
// pipeline preparation in `render_rgba`, the `@id` override lookup, the
// address-space-aware reserved-name scan, the bounds finiteness check, and
// the shader's clip, inside-the-solid and ground-occlusion text. Admit
// exactly the measured deltas.
// Implicit march options (Rust 1.99.1, Node 22.23.5, 2026-12-17): same-host
// main c31624c 2,659,639 / 1,181,334 / 958,248 -> 2,671,533 / 1,184,484 /
// 960,657 (+11,894 / +3,150 / +2,409). The bytes are the `march` request and
// its validation, the gradient route's two shader parts, and the march's
// crossing bisection, relaxation fallback and unresolved-ray search in the
// static implicit shader text. Admit exactly the measured deltas; headroom and
// compressor allowances are unchanged.
// i_triangle 0.53 (i_overlay 9.3, CI's Rust 1.99.1 and Node 26, 2026-12-17):
// main e8df727 2,672,226 / 1,184,494 / 960,577 -> 2,645,274 / 1,187,931 /
// 964,761 (-26,952 / +3,437 / +4,184) on the same CI host. The rewritten
// overlay and triangulation code is smaller but compresses less well. Raw
// shrank and keeps its ceiling; admit exactly the measured compressed growth.
// Headroom and compressor allowances are unchanged.
// Implicit-surface ground trace (2026-12-18): main 3af5e41 2,645,274 /
// 1,187,931 / 964,761 -> 2,661,942 / 1,197,008 / 970,256 (+16,668 / +9,077 /
// +5,495) on CI's host. The bytes are the heightfield grid, its caster and the
// trace's two passes and readback. Raw stays under its ceiling; admit exactly
// the measured compressed growth.
const ceilings = { raw: 2_672_819, gzip9: 1_192_054, brotli11: 967_280 };

// `raw` is the artifact and is measured exactly on each build; the ceiling
// covers the measured host variation without a percentage allowance.
// The compressed figures are not properties of the artifact alone: they are
// what *this host's* zlib and brotli make of it. A byte-identical wasm
// measures 569,364 gzip-9 under Node 24 and 26 and 569,404 under CI's Node,
// and 431,345 brotli-11 under Node 24/26 against 431,623 under Node 22 — so
// an exact compressed ceiling fails on a build that changed nothing. That is
// not hypothetical: it red-lined CI on the parent commit over a single byte.
// Allow the compressors 0.5% of headroom, which absorbs every version spread
// measured here and still catches the kilobyte-scale growth this ratchet
// exists to police; `raw` catches byte growth within one build environment.
const compressorTolerance = 0.005;
const allowances = {
  raw: 0,
  gzip9: Math.ceil(ceilings.gzip9 * compressorTolerance),
  brotli11: Math.ceil(ceilings.brotli11 * compressorTolerance),
};

for (const marker of ['fontdue', 'Geist Regular']) {
  if (wasm.includes(Buffer.from(marker))) {
    throw new Error(`render WASM unexpectedly embeds runtime font marker ${JSON.stringify(marker)}`);
  }
}
// A linked full TTF is emitted as a contiguous data segment. Pin a long,
// interior source slice so the ratchet detects that accidental inclusion even
// if compiler metadata strips the font's human-readable name table.
if (wasm.includes(font.subarray(4096, 4224))) {
  throw new Error('render WASM unexpectedly embeds the full Geist TTF');
}

console.log(JSON.stringify({ sizes, ceilings, allowances }, null, 2));
for (const [kind, ceiling] of Object.entries(ceilings)) {
  const limit = ceiling + allowances[kind];
  if (sizes[kind] > limit) {
    throw new Error(
      `render WASM ${kind} size ${sizes[kind]} exceeds ${ceiling}` +
        (allowances[kind] === 0 ? '' : ` (+${allowances[kind]} compressor allowance)`),
    );
  }
}
