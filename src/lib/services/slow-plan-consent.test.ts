import { describe, expect, test, vi } from "vitest";
import {
  ACCEPT_SLOW_HEADER,
  ACCEPT_SLOW_HEADER_VALUE,
  buildInferenceHeaders,
  fetchInference,
  parseSlowPlanConsentFromError,
  parseSlowPlanConsentFromResponse,
  parseSlowPlanConsentPayload,
  SlowPlanConsentContractError,
  type SlowPlanConsentPayload,
  SlowPlanConsentRequiredError,
} from "./slow-plan-consent.js";

const VALID_NUMERIC_PAYLOAD: SlowPlanConsentPayload = {
  error: "slow_plan_consent_required",
  model: "Qwen/Qwen2.5-32B-Instruct",
  strategy: "cpu_offload",
  strategy_label: "CPU offload (weights streamed from system RAM)",
  estimate_s: 7200,
  estimate_display: "~2h 00m (~0.4 tok/s)",
  estimate_rate: { value: 0.4, unit: "tok/s" },
  message:
    "Loading Qwen/Qwen2.5-32B-Instruct requires CPU offload (estimated: ~2h 00m (~0.4 tok/s)). This may take a very long time.",
};

const VALID_NO_ESTIMATE_PAYLOAD: SlowPlanConsentPayload = {
  error: "slow_plan_consent_required",
  model: "meta-llama/Llama-3.3-70B-Instruct",
  strategy: "full_cpu",
  strategy_label: "Full CPU execution",
  estimate_s: null,
  estimate_display: null,
  estimate_rate: null,
  message:
    "Loading meta-llama/Llama-3.3-70B-Instruct requires Full CPU execution (no estimate). This may take a very long time.",
};

describe("slow-plan consent Valibot schema", () => {
  test("parses a valid 409 payload with numeric estimate_s and tok/s rate", () => {
    expect(parseSlowPlanConsentPayload(VALID_NUMERIC_PAYLOAD)).toEqual(VALID_NUMERIC_PAYLOAD);
  });

  test("parses a valid 409 payload with s/step rate", () => {
    const stepPayload = {
      ...VALID_NUMERIC_PAYLOAD,
      estimate_s: 5400,
      estimate_display: "~1h 30m (~18 s/step)",
      estimate_rate: { value: 18, unit: "s/step" as const },
    };
    expect(parseSlowPlanConsentPayload(stepPayload)).toEqual(stepPayload);
  });

  test("parses a plan with no estimate: estimate_s, estimate_rate and estimate_display all null", () => {
    expect(parseSlowPlanConsentPayload(VALID_NO_ESTIMATE_PAYLOAD)).toEqual(
      VALID_NO_ESTIMATE_PAYLOAD,
    );
  });

  test("returns null for unrelated payloads and throws SlowPlanConsentContractError for malformed consent payloads", () => {
    expect(
      parseSlowPlanConsentPayload({
        ...VALID_NUMERIC_PAYLOAD,
        error: "model_already_loading",
      }),
    ).toBeNull();
    expect(parseSlowPlanConsentPayload(null)).toBeNull();
    expect(parseSlowPlanConsentPayload("not-an-object")).toBeNull();

    expect(() =>
      parseSlowPlanConsentPayload({
        error: "slow_plan_consent_required",
        model: "Qwen/Qwen2.5-32B-Instruct",
      }),
    ).toThrow(SlowPlanConsentContractError);

    expect(() =>
      parseSlowPlanConsentPayload({
        ...VALID_NUMERIC_PAYLOAD,
        estimate_s: -10,
      }),
    ).toThrow(SlowPlanConsentContractError);

    expect(() =>
      parseSlowPlanConsentPayload({
        ...VALID_NUMERIC_PAYLOAD,
        estimate_rate: { value: 0.4, unit: "fps" },
      }),
    ).toThrow(SlowPlanConsentContractError);
  });
});

describe("HTTP 409 response & error parsing", () => {
  test("parseSlowPlanConsentFromResponse extracts validated payload from HTTP 409", async () => {
    const response = new Response(JSON.stringify(VALID_NUMERIC_PAYLOAD), {
      status: 409,
      headers: { "Content-Type": "application/json" },
    });
    await expect(parseSlowPlanConsentFromResponse(response)).resolves.toEqual(
      VALID_NUMERIC_PAYLOAD,
    );
  });

  test("parseSlowPlanConsentFromResponse throws SlowPlanConsentContractError on malformed consent 409", async () => {
    const malformed = new Response(
      JSON.stringify({ error: "slow_plan_consent_required", model: "Qwen/Qwen2.5-32B-Instruct" }),
      { status: 409, headers: { "Content-Type": "application/json" } },
    );
    await expect(parseSlowPlanConsentFromResponse(malformed)).rejects.toThrow(
      SlowPlanConsentContractError,
    );
  });

  test("parseSlowPlanConsentFromResponse ignores non-409 responses and non-consent 409 bodies", async () => {
    const okResp = new Response(JSON.stringify(VALID_NUMERIC_PAYLOAD), { status: 200 });
    await expect(parseSlowPlanConsentFromResponse(okResp)).resolves.toBeNull();

    const otherConflict = new Response(JSON.stringify({ error: "port_in_use" }), { status: 409 });
    await expect(parseSlowPlanConsentFromResponse(otherConflict)).resolves.toBeNull();

    const plainTextConflict = new Response("Conflict", { status: 409 });
    await expect(parseSlowPlanConsentFromResponse(plainTextConflict)).resolves.toBeNull();
  });

  test("parseSlowPlanConsentFromError extracts from SlowPlanConsentRequiredError and Rust HTTP 409 strings", () => {
    const err = new SlowPlanConsentRequiredError(VALID_NO_ESTIMATE_PAYLOAD);
    expect(parseSlowPlanConsentFromError(err)).toEqual(VALID_NO_ESTIMATE_PAYLOAD);

    const rustProxyErr = `Engine returned HTTP 409 Conflict: ${JSON.stringify(VALID_NUMERIC_PAYLOAD)}`;
    expect(parseSlowPlanConsentFromError(rustProxyErr)).toEqual(VALID_NUMERIC_PAYLOAD);

    const malformed409 = `Engine returned HTTP 409 Conflict: ${JSON.stringify({ error: "slow_plan_consent_required", estimate_s: -5 })}`;
    expect(() => parseSlowPlanConsentFromError(malformed409)).toThrow(SlowPlanConsentContractError);

    const otherHttpErr = `Engine returned HTTP 500 Internal Server Error: ${JSON.stringify(VALID_NUMERIC_PAYLOAD)}`;
    expect(parseSlowPlanConsentFromError(otherHttpErr)).toBeNull();

    const nonConsent409 = `Engine returned HTTP 409 Conflict: ${JSON.stringify({ error: "other_conflict" })}`;
    expect(parseSlowPlanConsentFromError(nonConsent409)).toBeNull();
  });
});

describe("fetchInference service boundary", () => {
  test("throws SlowPlanConsentRequiredError on HTTP 409 with valid slow-plan payload", async () => {
    const mockFetch = vi.fn<typeof fetch>().mockResolvedValue(
      new Response(JSON.stringify(VALID_NUMERIC_PAYLOAD), {
        status: 409,
        headers: { "Content-Type": "application/json" },
      }),
    );

    const requestBody = JSON.stringify({
      model: "Qwen/Qwen2.5-32B-Instruct",
      messages: [{ role: "user", content: "Hello" }],
    });

    let caught: unknown;
    try {
      await fetchInference(
        "http://127.0.0.1:8765/v1/chat/completions",
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: requestBody,
        },
        { fetchImpl: mockFetch },
      );
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(SlowPlanConsentRequiredError);
    expect((caught as SlowPlanConsentRequiredError).payload).toEqual(VALID_NUMERIC_PAYLOAD);
    const [, calledInit] = mockFetch.mock.calls[0];
    const calledHeaders = new Headers(calledInit?.headers);
    expect(calledHeaders.get(ACCEPT_SLOW_HEADER)).toBeNull();
    expect(calledInit?.body).toBe(requestBody);
  });

  test("sends X-NeuroBrix-Accept-Slow: 1 when acceptSlow is true while keeping OpenAI JSON body untouched", async () => {
    const mockFetch = vi.fn<typeof fetch>().mockResolvedValue(
      new Response(JSON.stringify({ id: "cmpl-1", choices: [] }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );

    const openaiBody = JSON.stringify({
      model: "Qwen/Qwen2.5-32B-Instruct",
      messages: [{ role: "user", content: "Hello" }],
      stream: true,
    });

    const response = await fetchInference(
      "http://127.0.0.1:8765/v1/chat/completions",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: openaiBody,
      },
      { acceptSlow: true, fetchImpl: mockFetch },
    );

    expect(response.status).toBe(200);
    const [, calledInit] = mockFetch.mock.calls[0];
    const calledHeaders = new Headers(calledInit?.headers);
    expect(calledHeaders.get(ACCEPT_SLOW_HEADER)).toBe(ACCEPT_SLOW_HEADER_VALUE);
    expect(calledHeaders.get("Content-Type")).toBe("application/json");
    expect(calledInit?.body).toBe(openaiBody);
    expect(JSON.parse(String(calledInit?.body))).not.toHaveProperty("accept_slow");
  });

  test("returns non-consent 409 responses directly without throwing SlowPlanConsentRequiredError", async () => {
    const mockFetch = vi.fn<typeof fetch>().mockResolvedValue(
      new Response(JSON.stringify({ error: "session_conflict" }), {
        status: 409,
        headers: { "Content-Type": "application/json" },
      }),
    );

    const response = await fetchInference(
      "http://127.0.0.1:8765/v1/chat/completions",
      { method: "POST" },
      { fetchImpl: mockFetch },
    );
    expect(response.status).toBe(409);
  });

  test("buildInferenceHeaders does not attach X-NeuroBrix-Accept-Slow when acceptSlow is falsy", () => {
    const headers = buildInferenceHeaders(false, { "Content-Type": "application/json" });
    expect(headers.get(ACCEPT_SLOW_HEADER)).toBeNull();
    expect(headers.get("Content-Type")).toBe("application/json");
  });
});
