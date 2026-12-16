/**
 * Failure taxonomy for the image transcoder. The Rust core prefixes every
 * error message with a stable tag (`adapter-unavailable:`,
 * `driver-unsupported:`, `gpu:`, `parse:`, `encode:`, `shader:`); both the wasm and napi
 * bindings surface it verbatim as a JS error. {@link RenderError.from} parses that tag back into a typed `code` so
 * the transcoder can turn it into a structured issue and the browser worker /
 * CLI can decide whether to keep the last image (GPU faults) or report a
 * hard failure (bad GLB, encode error).
 */

/**
 * Stable failure codes surfaced to callers.
 *
 * - `adapter-unavailable` — no GPU adapter (WebGPU unsupported, headless Linux
 *   without Mesa). Keep-last-image case.
 * - `device-lost` — the GPU device dropped mid-render (Safari 26 bug, driver
 *   reset). Keep-last-image case; retries on the next geometry settle.
 * - `driver-unsupported` — the host's driver faults mid-render on this
 *   platform, so the render is refused first (32-bit ARM Linux, lavapipe from
 *   mesa 23 on). Deterministic: no retry or keep-last-image.
 * - `gpu` — any other GPU/driver fault during the render pass.
 * - `parse` — malformed GLB or out-of-range options.
 * - `encode` — encoder failure (JPEG for a translucent render).
 * - `shader` — implicit-surface WGSL did not compile.
 * - `unknown` — an error that carried no recognizable tag.
 *
 * @public
 */
export type RenderFailureCode =
  | 'adapter-unavailable'
  | 'device-lost'
  | 'driver-unsupported'
  | 'gpu'
  | 'parse'
  | 'encode'
  | 'shader'
  | 'unknown';

/** GPU-fault codes are transient: keep the last image and retry later. */
const gpuFaultCodes: ReadonlySet<RenderFailureCode> = new Set<RenderFailureCode>([
  'adapter-unavailable',
  'device-lost',
  'gpu',
]);

/**
 * Typed error carrying a {@link RenderFailureCode}.
 *
 * @public
 */
export class RenderError extends Error {
  /**
   * Convert any thrown value (JsError from wasm, napi Error, wasm trap,
   * non-Error throw) into a typed {@link RenderError}. Never throws — this is
   * the panic-containment boundary: malformed GLB data and driver failures
   * surface as structured errors rather than unhandled crashes.
   *
   * @param error - The thrown value to classify.
   * @returns A typed {@link RenderError} with the parsed failure code.
   */
  public static from(error: unknown): RenderError {
    if (error instanceof RenderError) {
      return error;
    }

    const message = error instanceof Error ? error.message : String(error);
    return new RenderError(classify(message), message, error);
  }

  /** Stable machine-readable failure classification. */
  public readonly code: RenderFailureCode;

  /**
   * Construct a typed render error.
   *
   * @param code - Failure taxonomy code.
   * @param message - Human-readable message (typically the core's tagged text).
   * @param cause - The value this error wraps, kept for its stack.
   */
  public constructor(code: RenderFailureCode, message: string, cause?: unknown) {
    super(message, { cause });
    this.name = 'RenderError';
    this.code = code;
  }

  /**
   * `true` when the failure is a transient GPU fault (adapter/device/driver),
   * where the caller should keep the existing image rather than surface an
   * error. `false` for deterministic input/encode faults that will recur.
   *
   * @returns Whether the failure is a transient GPU fault.
   */
  public get isGpuFault(): boolean {
    return gpuFaultCodes.has(this.code);
  }
}

/** Map a core error message to its {@link RenderFailureCode} by leading tag. */
/**
 * Map a core error message to its {@link RenderFailureCode} by leading tag.
 *
 * @param message - The error message emitted by the render core.
 * @returns The matching failure code, or `unknown` for an untagged message.
 */
function classify(message: string): RenderFailureCode {
  const normalized = message.toLowerCase();
  // Device loss can arrive tagged `gpu:` (map_async drop) or from the driver.
  // Check the phrase before the generic gpu tag so it gets its own code.
  if (normalized.includes('device lost') || normalized.includes('device-lost')) {
    return 'device-lost';
  }
  if (normalized.startsWith('adapter-unavailable:')) {
    return 'adapter-unavailable';
  }
  if (normalized.startsWith('driver-unsupported:')) {
    return 'driver-unsupported';
  }
  if (normalized.startsWith('gpu:')) {
    return 'gpu';
  }
  if (normalized.startsWith('parse:')) {
    return 'parse';
  }
  if (normalized.startsWith('encode:')) {
    return 'encode';
  }
  if (normalized.startsWith('shader:')) {
    return 'shader';
  }
  return 'unknown';
}
