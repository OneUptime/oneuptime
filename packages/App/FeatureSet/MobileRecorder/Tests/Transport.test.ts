import { gunzipSync, strFromU8 } from "fflate";
import {
  MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST,
  SESSION_REPLAY_CONTENT_TYPE,
  SESSION_REPLAY_LEGACY_CONTENT_TYPE,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SessionReplayChunkEnvelope,
} from "../src/Contract";
import {
  ReplayFetch,
  validateStartOptions,
  ValidatedStartOptions,
} from "../src/Config";
import ReplayOutbox, { frameId, PersistedReplayFrame } from "../src/Outbox";
import ReplayTransport, {
  CHUNK_POST_TIMEOUT_MS,
  EncodedReplayFrame,
  addRetryJitter,
  encodeReplayFrame,
  ReplayTransportOptions,
} from "../src/Transport";
import { envelope, MemoryStorage, response, startOptions } from "./TestUtils";

interface SplitWireResult {
  envelope: Record<string, unknown>;
  payload: unknown;
  compressed: Uint8Array;
}

function splitWire(body: Uint8Array): SplitWireResult {
  const newline: number = body.indexOf(10);
  const wireEnvelope: Record<string, unknown> = JSON.parse(
    strFromU8(body.slice(0, newline)),
  ) as Record<string, unknown>;
  const compressed: Uint8Array = body.slice(newline + 1);
  return {
    envelope: wireEnvelope,
    payload: JSON.parse(strFromU8(gunzipSync(compressed))),
    compressed,
  };
}

async function seed(outbox: ReplayOutbox, index: number): Promise<void> {
  const frameEnvelope: SessionReplayChunkEnvelope = envelope({
    chunkIndex: index,
  });
  await outbox.enqueue({
    id: frameId(frameEnvelope),
    envelope: frameEnvelope,
    payload: JSON.stringify([{ index }]),
    attempts: 0,
    createdAtUnixMs: Date.now() + index,
  });
}

describe("mobile replay transport", () => {
  /*
   * A customer who routes the SDK through their own edge puts a web
   * application firewall in front of OneUptime. Rule 920420 of the OWASP
   * Core Rule Set refuses the vendor content type, and 921110 reads the
   * envelope line raw; see Common/Utils/Rum/SessionReplayWireEncoding.
   */
  test("frames the envelope line so a CRS firewall's smuggling rule has nothing to match", () => {
    const hostile: SessionReplayChunkEnvelope = envelope({
      url: "app://com.example.checkout/search/gadget+case%20x%0Ay",
      meta: {
        entryUrl: "app://com.example.checkout/?a=REDACTED&b=REDACTED",
        browserName: "React Native",
        browserVersion: "0.73",
        osName: "Android",
        deviceType: "mobile",
        viewportWidth: 390,
        viewportHeight: 844,
        identifiedUserTraits: {
          name: "Bridget Jones",
          note: "GET /v1 HTTP/1.1 & 50%",
        },
      },
    });

    const encoded: EncodedReplayFrame = encodeReplayFrame(
      hostile,
      JSON.stringify([{ ok: true }]),
    );

    const newline: number = encoded.body.indexOf(10);
    const line: string = strFromU8(encoded.body.slice(0, newline + 1));

    expect(line.endsWith(" \n")).toBe(true);
    expect(line).not.toMatch(/[%&]|http\//i);

    const frame: SplitWireResult = splitWire(encoded.body);

    expect(frame.envelope["url"]).toBe(hostile.url);
    expect(frame.envelope["meta"]).toEqual(hostile.meta);
    expect(frame.payload).toEqual([{ ok: true }]);
    expect(frame.envelope["payloadBytes"]).toBe(frame.compressed.byteLength);
  });

  test("posts as application/octet-stream, not the vendor type", () => {
    expect(SESSION_REPLAY_CONTENT_TYPE).toBe("application/octet-stream");
    expect(SESSION_REPLAY_CONTENT_TYPE).not.toBe(
      SESSION_REPLAY_LEGACY_CONTENT_TYPE,
    );
  });

  test("builds the newline-framed contract with real gzip, never raw deflate", () => {
    const encoded: EncodedReplayFrame = encodeReplayFrame(
      envelope(),
      JSON.stringify([{ ok: true }]),
    );
    const frame: SplitWireResult = splitWire(encoded.body);
    expect(Array.from(frame.compressed.slice(0, 2))).toEqual([0x1f, 0x8b]);
    expect(frame.payload).toEqual([{ ok: true }]);
    expect(frame.envelope["payloadEncoding"]).toBe("gzip");
    expect(frame.envelope["payloadBytes"]).toBe(frame.compressed.byteLength);
  });

  test("persists before POST and sends native headers without browser Origin", async () => {
    const storage: MemoryStorage = new MemoryStorage();
    const outbox: ReplayOutbox = new ReplayOutbox(storage, "app");
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string, init?: NonNullable<Parameters<ReplayFetch>[1]>) => {
        expect(
          Array.from(storage.values.keys()).some((key: string) => {
            return key.endsWith("/outbox-v2");
          }),
        ).toBe(true);
        expect(init?.headers?.["Content-Type"]).toBe(
          SESSION_REPLAY_CONTENT_TYPE,
        );
        expect(init?.headers?.[SESSION_REPLAY_RECORDER_KIND_HEADER]).toBe(
          "rn-view-tree",
        );
        expect(
          init?.headers?.[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER],
        ).toBe("com.example.checkout");
        expect(init?.headers).not.toHaveProperty("Origin");
        const decoded: SplitWireResult = splitWire(init?.body as Uint8Array);
        expect(decoded.payload).toEqual([{ safe: true }]);
        return response(202, { directive: "continue", configEpoch: 1 });
      },
    );
    const validated: ValidatedStartOptions = validateStartOptions(
      startOptions({ fetch }),
    )!;
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validated,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic: jest.fn(),
    });
    await transport.enqueue(envelope(), JSON.stringify([{ safe: true }]));
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(await outbox.list()).toEqual([]);
    transport.destroy();
  });

  test("retains network failures durably and a new transport restores them", async () => {
    jest.useFakeTimers();
    const storage: MemoryStorage = new MemoryStorage();
    const outbox: ReplayOutbox = new ReplayOutbox(storage, "app");
    const failingFetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string) => {
        throw new Error("offline");
      },
    );
    const first: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(
        startOptions({ fetch: failingFetch }),
      )!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic: jest.fn(),
    });
    await first.enqueue(envelope(), "[]");
    /*
     * Offline mode: a request that never reached the server keeps the
     * frame without spending one of its attempts.
     */
    expect(await outbox.list()).toHaveLength(1);
    expect((await outbox.list())[0]?.attempts).toBe(0);
    first.destroy();

    const acceptedFetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string) => {
        return response(202, { directive: "continue", configEpoch: 1 });
      },
    );
    const second: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(
        startOptions({ fetch: acceptedFetch }),
      )!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic: jest.fn(),
    });
    await second.restore();
    expect(acceptedFetch).toHaveBeenCalledTimes(1);
    expect(await outbox.list()).toEqual([]);
    second.destroy();
    jest.useRealTimers();
  });

  test("aborts and releases the drain when React Native fetch never settles", async () => {
    jest.useFakeTimers();
    const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
    let requestSignal: AbortSignal | undefined;
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (
        _url: string,
        init: NonNullable<Parameters<ReplayFetch>[1]> = {},
      ) => {
        return await new Promise<never>(() => {
          requestSignal = init.signal;
        });
      },
    );
    const onDiagnostic: jest.MockedFunction<
      ReplayTransportOptions["onDiagnostic"]
    > = jest.fn();
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(startOptions({ fetch }))!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic,
    });

    const uploading: Promise<void> = transport.enqueue(envelope(), "[]");
    for (
      let step: number = 0;
      step < 200 && fetch.mock.calls.length === 0;
      step += 1
    ) {
      await Promise.resolve();
    }
    expect(fetch).toHaveBeenCalledTimes(1);
    await jest.advanceTimersByTimeAsync(CHUNK_POST_TIMEOUT_MS);
    await uploading;

    expect(requestSignal?.aborted).toBe(true);
    expect(onDiagnostic).toHaveBeenCalledWith("chunk-post-timeout", {
      chunkIndex: 0,
    });
    /* A request that never got an answer is the network: no attempt spent. */
    expect(await outbox.list()).toHaveLength(1);
    expect((await outbox.list())[0]?.attempts).toBe(0);
    transport.destroy();
    jest.useRealTimers();
  });

  test("destroy aborts an in-flight request and releases its drain immediately", async () => {
    const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
    let requestSignal: AbortSignal | undefined;
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (
        _url: string,
        init: NonNullable<Parameters<ReplayFetch>[1]> = {},
      ) => {
        return await new Promise<never>(() => {
          requestSignal = init.signal;
        });
      },
    );
    const onDiagnostic: jest.MockedFunction<
      ReplayTransportOptions["onDiagnostic"]
    > = jest.fn();
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(startOptions({ fetch }))!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic,
    });

    const uploading: Promise<void> = transport.enqueue(envelope(), "[]");
    for (
      let step: number = 0;
      step < 200 && fetch.mock.calls.length === 0;
      step += 1
    ) {
      await Promise.resolve();
    }
    expect(fetch).toHaveBeenCalledTimes(1);
    transport.destroy();
    await uploading;

    expect(requestSignal?.aborted).toBe(true);
    expect(onDiagnostic).not.toHaveBeenCalled();
  });

  test("a 204 stop header halts capture and clears every queued frame", async () => {
    const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
    await seed(outbox, 0);
    await seed(outbox, 1);
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string) => {
        return response(
          204,
          {},
          {
            "x-oneuptime-replay-directive": "stop",
            "x-oneuptime-replay-reason": "budget-exhausted",
          },
        );
      },
    );
    const onDirective: jest.MockedFunction<
      ReplayTransportOptions["onDirective"]
    > = jest.fn();
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(startOptions({ fetch }))!,
      outbox,
      onDirective,
      onDiagnostic: jest.fn(),
    });
    await transport.restore();
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(onDirective).toHaveBeenCalledWith("stop", "budget-exhausted");
    expect(await outbox.list()).toEqual([]);
  });

  test("an accepted 204 throttle removes only that batch and waits before the next", async () => {
    jest.useFakeTimers();
    const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
    for (
      let i: number = 0;
      i <= MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST;
      i += 1
    ) {
      await seed(outbox, i);
    }
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string) => {
        return response(
          204,
          {},
          {
            "x-oneuptime-replay-directive": "throttle",
            "retry-after": "30",
          },
        );
      },
    );
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(startOptions({ fetch }))!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic: jest.fn(),
    });
    await transport.restore();
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(
      (await outbox.list()).map((item: PersistedReplayFrame) => {
        return item.envelope.chunkIndex;
      }),
    ).toEqual([MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST]);
    transport.destroy();
    jest.useRealTimers();
  });

  test("retry-after zero drains remaining batches after the current drain settles", async () => {
    jest.useFakeTimers();
    const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
    for (
      let i: number = 0;
      i <= MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST;
      i += 1
    ) {
      await seed(outbox, i);
    }
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string) => {
        return response(
          204,
          {},
          {
            "x-oneuptime-replay-directive": "throttle",
            "retry-after": "0",
          },
        );
      },
    );
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(startOptions({ fetch }))!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic: jest.fn(),
    });
    await transport.restore();
    expect(fetch).toHaveBeenCalledTimes(1);
    await jest.runOnlyPendingTimersAsync();
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(await outbox.list()).toEqual([]);
    transport.destroy();
    jest.useRealTimers();
  });

  /*
   * Issue #8928: Number() read "1.5" as a second and a half and "  " as 0 -
   * the rest drained at once, and a server that kept answering so was asked
   * in a loop - and read a date as nothing. Retry-After is read as RFC 9110
   * writes it now (src/RetryAfter.ts, Common's copied), plus bounded positive
   * jitter so fleets do not retry in lockstep.
   */
  test.each([
    ["1.5", 15_000],
    ["  ", 15_000],
    ["5 seconds", 15_000],
    ["-5", 15_000],
    ["0", 1_000],
    ["Mon, 16 Nov 2026 10:00:20 GMT", 20_000],
    ["Monday, 16-Nov-26 10:00:20 GMT", 20_000],
    ["Mon Nov 16 10:00:20 2026", 20_000],
    ["Mon, 16 Nov 2026 11:00:00 GMT", 300_000],
  ])(
    "a throttle's Retry-After of %j waits at least %d ms (+ bounded jitter) before the next batch",
    async (retryAfter: string, waitMs: number) => {
      jest.useFakeTimers({ now: Date.UTC(2026, 10, 16, 10, 0, 0) });
      const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
      for (
        let i: number = 0;
        i <= MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST;
        i += 1
      ) {
        await seed(outbox, i);
      }
      const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
        async (_url: string) => {
          return response(
            204,
            {},
            {
              "x-oneuptime-replay-directive": "throttle",
              "retry-after": retryAfter,
            },
          );
        },
      );
      const transport: ReplayTransport = new ReplayTransport({
        startOptions: validateStartOptions(startOptions({ fetch }))!,
        outbox,
        onDirective: jest.fn(),
        onDiagnostic: jest.fn(),
      });
      await transport.restore();
      expect(fetch).toHaveBeenCalledTimes(1);

      await jest.advanceTimersByTimeAsync(waitMs - 1);
      expect(fetch).toHaveBeenCalledTimes(1);

      const maxJitterMs: number = Math.min(Math.round(waitMs * 0.25), 15_000);
      await jest.advanceTimersByTimeAsync(maxJitterMs + 1);
      expect(fetch).toHaveBeenCalledTimes(2);
      transport.destroy();
      jest.useRealTimers();
    },
  );

  test("packs up to MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST (8) frames per POST during drain", async () => {
    const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
    for (let i: number = 0; i < 10; i += 1) {
      await seed(outbox, i);
    }

    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string) => {
        return response(202, { directive: "continue", configEpoch: 1 });
      },
    );
    const transport: ReplayTransport = new ReplayTransport({
      startOptions: validateStartOptions(startOptions({ fetch }))!,
      outbox,
      onDirective: jest.fn(),
      onDiagnostic: jest.fn(),
    });
    await transport.restore();

    /* 10 queued frames -> 2 POSTs: 8 frames + 2 frames. */
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(await outbox.list()).toEqual([]);

    const spy: jest.SpyInstance = jest
      .spyOn(Math, "random")
      .mockReturnValue(0.5);
    expect(addRetryJitter(20_000)).toBe(22_500);
    spy.mockRestore();
    transport.destroy();
  });

  /*
   * A key that is switched off, or that is pinned to another app, is refused
   * to every chunk alike: the first answer ends the recording, and the
   * diagnostics say in the server's words what is wrong.
   */
  test.each([
    [
      403,
      {
        error: "key-disabled",
        message: "This telemetry ingestion key has been disabled.",
        directive: "stop",
        reason: "key-disabled",
        configEpoch: 0,
      },
      {
        reason: "key-disabled",
        message: "This telemetry ingestion key has been disabled.",
      },
    ],
    [
      401,
      { message: "Invalid service token" },
      { reason: null, message: "Invalid service token" },
    ],
    [
      400,
      {
        error: "recorder-kind-mismatch",
        message: "The recorder kind of this request differs from its header.",
        directive: "stop",
        reason: "recorder-kind-mismatch",
      },
      {
        reason: "recorder-kind-mismatch",
        message: "The recorder kind of this request differs from its header.",
      },
    ],
    [
      403,
      { message: "<html>Request blocked</html>" },
      { reason: null, message: null },
    ],
  ])(
    "stops at the first HTTP %s and says why: %j",
    async (
      status: number,
      body: Record<string, unknown>,
      why: { reason: string | null; message: string | null },
    ) => {
      const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
      await seed(outbox, 0);
      await seed(outbox, 1);
      const fetch: jest.Mock = jest.fn(async () => {
        return response(status, body);
      });
      const onDirective: jest.Mock = jest.fn();
      const onDiagnostic: jest.Mock = jest.fn();
      const transport: ReplayTransport = new ReplayTransport({
        startOptions: validateStartOptions(startOptions({ fetch }))!,
        outbox,
        onDirective,
        onDiagnostic,
      });
      await transport.restore();

      expect(fetch).toHaveBeenCalledTimes(1);
      expect(onDirective).toHaveBeenCalledTimes(1);
      expect(onDirective).toHaveBeenCalledWith(
        "stop",
        why.reason ?? "transport-disabled",
      );
      expect(onDiagnostic).toHaveBeenCalledWith("transport-disabled", {
        status,
        ...why,
      });
      expect(await outbox.list()).toEqual([]);
    },
  );

  test.each([401, 403, 404])(
    "terminal HTTP %s clears sensitive persisted backlog",
    async (status: number) => {
      const outbox: ReplayOutbox = new ReplayOutbox(new MemoryStorage(), "app");
      await seed(outbox, 0);
      await seed(outbox, 1);
      const transport: ReplayTransport = new ReplayTransport({
        startOptions: validateStartOptions(
          startOptions({
            fetch: jest.fn(async () => {
              return response(status);
            }),
          }),
        )!,
        outbox,
        onDirective: jest.fn(),
        onDiagnostic: jest.fn(),
      });
      await transport.restore();
      expect(await outbox.list()).toEqual([]);
    },
  );
});
