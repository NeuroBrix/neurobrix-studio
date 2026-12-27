import { beforeEach, describe, expect, test, vi } from "vitest";
import type { SlowPlanConsentPayload, StreamEvent } from "./studio.js";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => {
  class MockChannel<T> {
    onmessage: ((event: T) => void) | null = null;
  }
  return {
    Channel: MockChannel,
    invoke: (...args: unknown[]) => mockInvoke(...args),
    isTauri: () => true,
  };
});

import {
  generateMedia,
  SlowPlanConsentContractError,
  SlowPlanConsentRequiredError,
  StreamEventContractError,
  streamChat,
} from "./studio.js";

const CONSENT_PAYLOAD: SlowPlanConsentPayload = {
  error: "slow_plan_consent_required",
  model: "Qwen/Qwen2.5-32B-Instruct",
  strategy: "cpu_offload",
  strategy_label: "CPU offload (weights streamed from system RAM)",
  estimate_s: 7200,
  estimate_display: "~2h 00m (~0.4 tok/s)",
  estimate_rate: { value: 0.4, unit: "tok/s" },
  message:
    "Loading Qwen/Qwen2.5-32B-Instruct requires CPU offload. This may take a very long time.",
};

describe("studio inference service slow-plan consent boundary", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  test("streamChat throws SlowPlanConsentRequiredError on HTTP 409 without forwarding raw 409 error event", async () => {
    const http409Err = `Engine returned HTTP 409 Conflict: ${JSON.stringify(CONSENT_PAYLOAD)}`;
    mockInvoke.mockImplementationOnce(
      async (
        _cmd: string,
        args: { onEvent: { onmessage: ((ev: StreamEvent) => void) | null } },
      ) => {
        args.onEvent.onmessage?.({ event: "error", message: http409Err });
        throw http409Err;
      },
    );

    const receivedEvents: StreamEvent[] = [];
    await expect(
      streamChat(
        {
          baseUrl: "http://127.0.0.1:8765/v1",
          model: CONSENT_PAYLOAD.model,
          messages: [{ role: "user", content: "Hello" }],
        },
        (ev) => receivedEvents.push(ev),
      ),
    ).rejects.toMatchObject({
      name: "SlowPlanConsentRequiredError",
      payload: CONSENT_PAYLOAD,
    });

    expect(receivedEvents).toEqual([]);
  });

  test("streamChat forwards acceptSlow: true on retry", async () => {
    mockInvoke.mockResolvedValueOnce(undefined);

    await streamChat(
      {
        baseUrl: "http://127.0.0.1:8765/v1",
        model: CONSENT_PAYLOAD.model,
        messages: [{ role: "user", content: "Hello" }],
        acceptSlow: true,
      },
      () => {},
    );

    expect(mockInvoke).toHaveBeenCalledWith(
      "inference_chat_stream",
      expect.objectContaining({
        request: expect.objectContaining({ acceptSlow: true }),
      }),
    );
  });

  test("generateMedia throws SlowPlanConsentRequiredError on HTTP 409 and forwards acceptSlow: true on retry", async () => {
    const http409Err = `Engine returned HTTP 409 Conflict: ${JSON.stringify(CONSENT_PAYLOAD)}`;
    mockInvoke.mockRejectedValueOnce(http409Err).mockResolvedValueOnce({
      media: [
        {
          dataUrl: "data:image/png;base64,AAAA",
          savedPath: "/tmp/out.png",
          mimeType: "image/png",
        },
      ],
    });

    let caught: unknown;
    try {
      await generateMedia({
        baseUrl: "http://127.0.0.1:8765/v1",
        model: CONSENT_PAYLOAD.model,
        route: "images",
        fields: { prompt: "Draw a mountain" },
      });
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(SlowPlanConsentRequiredError);
    expect((caught as SlowPlanConsentRequiredError).payload).toEqual(CONSENT_PAYLOAD);

    const reply = await generateMedia({
      baseUrl: "http://127.0.0.1:8765/v1",
      model: CONSENT_PAYLOAD.model,
      route: "images",
      fields: { prompt: "Draw a mountain" },
      acceptSlow: true,
    });
    expect(reply.media[0].savedPath).toBe("/tmp/out.png");
    expect(mockInvoke).toHaveBeenLastCalledWith(
      "inference_generate_media",
      expect.objectContaining({
        request: expect.objectContaining({ acceptSlow: true }),
      }),
    );
  });

  test("streamChat validates valid channel events and rejects malformed channel payloads as StreamEventContractError", async () => {
    mockInvoke.mockImplementationOnce(
      async (_cmd: string, args: { onEvent: { onmessage: ((ev: unknown) => void) | null } }) => {
        args.onEvent.onmessage?.({ event: "delta", content: "Hello", reasoning: "Thinking" });
        args.onEvent.onmessage?.({ event: "done" });
      },
    );

    const validEvents: StreamEvent[] = [];
    await streamChat(
      {
        baseUrl: "http://127.0.0.1:8765/v1",
        model: CONSENT_PAYLOAD.model,
        messages: [{ role: "user", content: "Hello" }],
      },
      (ev) => validEvents.push(ev),
    );
    expect(validEvents).toEqual([
      { event: "delta", content: "Hello", reasoning: "Thinking" },
      { event: "done" },
    ]);

    mockInvoke.mockImplementationOnce(
      async (_cmd: string, args: { onEvent: { onmessage: ((ev: unknown) => void) | null } }) => {
        args.onEvent.onmessage?.({ event: "delta", content: 12345 });
        args.onEvent.onmessage?.({ event: "unexpected_variant" });
      },
    );

    const invalidEvents: StreamEvent[] = [];
    await expect(
      streamChat(
        {
          baseUrl: "http://127.0.0.1:8765/v1",
          model: CONSENT_PAYLOAD.model,
          messages: [{ role: "user", content: "Hello" }],
        },
        (ev) => invalidEvents.push(ev),
      ),
    ).rejects.toThrow(StreamEventContractError);
    expect(invalidEvents).toEqual([]);
  });

  test("streamChat surfaces malformed slow_plan_consent_required error payload as SlowPlanConsentContractError", async () => {
    const malformed409 = `Engine returned HTTP 409 Conflict: ${JSON.stringify({
      error: "slow_plan_consent_required",
      model: CONSENT_PAYLOAD.model,
    })}`;
    mockInvoke.mockImplementationOnce(
      async (_cmd: string, args: { onEvent: { onmessage: ((ev: unknown) => void) | null } }) => {
        args.onEvent.onmessage?.({ event: "error", message: malformed409 });
        throw malformed409;
      },
    );

    const receivedEvents: StreamEvent[] = [];
    await expect(
      streamChat(
        {
          baseUrl: "http://127.0.0.1:8765/v1",
          model: CONSENT_PAYLOAD.model,
          messages: [{ role: "user", content: "Hello" }],
        },
        (ev) => receivedEvents.push(ev),
      ),
    ).rejects.toThrow(SlowPlanConsentContractError);
    expect(receivedEvents).toEqual([]);
  });
});
