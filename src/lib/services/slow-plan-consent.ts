import * as v from "valibot";

export const ACCEPT_SLOW_HEADER = "X-NeuroBrix-Accept-Slow" as const;
export const ACCEPT_SLOW_HEADER_VALUE = "1" as const;
export const SLOW_PLAN_CONSENT_ERROR_CODE = "slow_plan_consent_required" as const;

export const slowPlanEstimateRateSchema = v.object({
  value: v.pipe(v.number(), v.finite(), v.minValue(0)),
  unit: v.picklist(["tok/s", "s/step"]),
});

export type SlowPlanEstimateRate = v.InferOutput<typeof slowPlanEstimateRateSchema>;

/**
 * Validated HTTP 409 Conflict payload returned by the NeuroBrix engine when
 * Prism selects a slow execution plan (`cpu_offload`, `full_cpu`, or >= 1h)
 * and requires explicit user consent before proceeding.
 */
export const slowPlanConsentPayloadSchema = v.object({
  error: v.literal(SLOW_PLAN_CONSENT_ERROR_CODE),
  model: v.pipe(v.string(), v.minLength(1)),
  strategy: v.pipe(v.string(), v.minLength(1)),
  strategy_label: v.string(),
  estimate_s: v.nullable(v.pipe(v.number(), v.finite(), v.minValue(0))),
  estimate_display: v.string(),
  estimate_rate: v.nullable(slowPlanEstimateRateSchema),
  message: v.string(),
});

export type SlowPlanConsentPayload = v.InferOutput<typeof slowPlanConsentPayloadSchema>;

/**
 * Typed error surfaced at the service boundary when an inference request
 * returns HTTP 409 with a valid `slow_plan_consent_required` payload.
 */
export class SlowPlanConsentRequiredError extends Error {
  readonly payload: SlowPlanConsentPayload;

  constructor(payload: SlowPlanConsentPayload) {
    super(
      payload.message ||
        `Slow execution plan requires consent for ${payload.model} (${payload.strategy_label || payload.strategy}).`,
    );
    this.name = "SlowPlanConsentRequiredError";
    this.payload = payload;
  }
}

/**
 * Validate an unknown value against the slow-plan consent payload contract.
 * Returns `null` for any non-matching or malformed payload without fabricating defaults.
 */
export function parseSlowPlanConsentPayload(raw: unknown): SlowPlanConsentPayload | null {
  const parsed = v.safeParse(slowPlanConsentPayloadSchema, raw);
  return parsed.success ? parsed.output : null;
}

/**
 * Inspect an HTTP Response for a `409 Conflict` slow-plan consent payload.
 * Returns `null` if the status is not 409 or the JSON body does not match the contract.
 */
export async function parseSlowPlanConsentFromResponse(
  response: Response,
): Promise<SlowPlanConsentPayload | null> {
  if (response.status !== 409) {
    return null;
  }
  try {
    const raw: unknown = await response.clone().json();
    return parseSlowPlanConsentPayload(raw);
  } catch {
    return null;
  }
}

/**
 * Extract and validate a slow-plan consent payload from an unknown thrown error
 * (including `SlowPlanConsentRequiredError`, structured IPC objects, or Rust
 * HTTP proxy error strings of the form `"Engine returned HTTP 409 ...: {json}"`).
 */
export function parseSlowPlanConsentFromError(error: unknown): SlowPlanConsentPayload | null {
  if (error instanceof SlowPlanConsentRequiredError) {
    return error.payload;
  }
  if (typeof error === "object" && error !== null) {
    const direct = parseSlowPlanConsentPayload(error);
    if (direct) return direct;
  }

  const text = typeof error === "string" ? error : error instanceof Error ? error.message : null;
  if (!text) {
    return null;
  }

  const trimmed = text.trim();
  const candidates: string[] = [];
  if (trimmed.startsWith("{")) {
    candidates.push(trimmed);
  } else if (/\bHTTP\s+409\b/i.test(trimmed)) {
    const jsonStart = trimmed.indexOf("{");
    if (jsonStart >= 0) {
      candidates.push(trimmed.slice(jsonStart));
    }
  }

  for (const candidate of candidates) {
    try {
      const parsedJson: unknown = JSON.parse(candidate);
      const validated = parseSlowPlanConsentPayload(parsedJson);
      if (validated) return validated;
    } catch {
      // Not valid JSON; continue.
    }
  }
  return null;
}

/**
 * Build HTTP headers for an inference request. When `acceptSlow` is true, adds
 * `X-NeuroBrix-Accept-Slow: 1` without mutating the caller's headers or JSON body.
 */
export function buildInferenceHeaders(acceptSlow?: boolean, baseHeaders?: HeadersInit): Headers {
  const headers = new Headers(baseHeaders);
  if (acceptSlow) {
    headers.set(ACCEPT_SLOW_HEADER, ACCEPT_SLOW_HEADER_VALUE);
  }
  return headers;
}

/**
 * Execute an HTTP inference request, attaching `X-NeuroBrix-Accept-Slow: 1` when
 * `acceptSlow: true`, and throwing `SlowPlanConsentRequiredError` when the server
 * responds with HTTP 409 and a valid slow-plan consent payload.
 */
export async function fetchInference(
  url: string,
  init: RequestInit = {},
  options?: { acceptSlow?: boolean; fetchImpl?: typeof fetch },
): Promise<Response> {
  const fetchFn = options?.fetchImpl ?? globalThis.fetch;
  const headers = buildInferenceHeaders(options?.acceptSlow, init.headers);
  const response = await fetchFn(url, { ...init, headers });

  if (response.status === 409) {
    const payload = await parseSlowPlanConsentFromResponse(response);
    if (payload) {
      throw new SlowPlanConsentRequiredError(payload);
    }
  }

  return response;
}
