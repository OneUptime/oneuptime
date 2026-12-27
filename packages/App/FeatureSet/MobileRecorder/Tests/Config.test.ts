import {
  CONFIG_FETCH_TIMEOUT_MS,
  ReplayFetch,
  ResolvedReplayConfig,
  ValidatedStartOptions,
  fetchReplayConfig,
  forgetReplayConfig,
  loadCachedReplayConfig,
  mobileRequestHeaders,
  normalizeIngestHost,
  normalizeMobileAppIdentifier,
  normalizeRumAppIdentifier,
  normalizeReplayConfig,
  replayConfigCacheKey,
  saveReplayConfig,
  validateStartOptions,
} from "../src/Config";
import {
  MOBILE_RECORDER_KIND,
  SESSION_REPLAY_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_MAX_OFFLINE_DELAY_MS,
  SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER,
  SESSION_REPLAY_RECORDER_KIND_HEADER,
  SESSION_REPLAY_USER_REF_HEADER,
  SessionReplayConsentMode,
  SessionReplayMaskingMode,
} from "../src/Contract";
import {
  enabledConfig,
  MemoryStorage,
  response,
  startOptions,
} from "./TestUtils";
import { sanitizeRoute } from "../src/Sanitize";

describe("mobile recorder configuration", () => {
  test.each([
    ["com.example.checkout", "com.example.checkout"],
    ["  COM.Example.Checkout-Beta  ", "com.example.checkout-beta"],
    ["io.oneuptime.app_beta", "io.oneuptime.app_beta"],
    ["1.example.app2", "1.example.app2"],
  ])(
    "normalizes valid package/bundle id %s",
    (input: string, expected: string) => {
      expect(normalizeMobileAppIdentifier(input)).toBe(expected);
    },
  );

  test.each([
    "",
    "checkout",
    ".com.example",
    "com.example.",
    "com..example",
    "com.example/app",
    "com.example:443",
    "com.example app",
    "com.*.example",
    "com._example.app",
    "com.example_.app",
    "com.-example.app",
    "com.example-.app",
    "cøm.example.app",
  ])("rejects backend-invalid mobile identifier %j", (identifier: string) => {
    expect(normalizeMobileAppIdentifier(identifier)).toBeNull();
  });

  test("accepts only a deterministic ingest origin", () => {
    expect(normalizeIngestHost("https://example.com/")).toBe(
      "https://example.com",
    );
    expect(normalizeIngestHost("http://localhost:3002")).toBe(
      "http://localhost:3002",
    );
    expect(normalizeIngestHost("https://example.com/path")).toBeNull();
    expect(normalizeIngestHost("https://user@example.com")).toBeNull();
    expect(normalizeIngestHost("https://example.com?next=evil")).toBeNull();
    expect(normalizeIngestHost("javascript:alert(1)")).toBeNull();
  });

  test("validates, trims, and canonicalizes startup options", () => {
    const validated: ValidatedStartOptions | null = validateStartOptions(
      startOptions({
        host: "https://oneuptime.example/",
        mobileAppIdentifier: "COM.Example.Checkout",
      }),
    );
    expect(validated?.host).toBe("https://oneuptime.example");
    expect(validated?.mobileAppIdentifier).toBe("com.example.checkout");
    expect(
      validateStartOptions(null as unknown as ReturnType<typeof startOptions>),
    ).toBeNull();
  });

  test("accepts the server's broader RUM application identifier grammar", () => {
    expect(normalizeRumAppIdentifier("  Checkout Mobile Production  ")).toBe(
      "Checkout Mobile Production",
    );
    expect(normalizeRumAppIdentifier("service/name:mobile")).toBe(
      "service/name:mobile",
    );
    expect(normalizeRumAppIdentifier("bad\nheader")).toBeNull();
  });

  test("sends both mobile routing headers and never sets browser Origin", async () => {
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (_url: string, init?: { headers?: Record<string, string> }) => {
        expect(init?.headers?.[SESSION_REPLAY_APP_IDENTIFIER_HEADER]).toBe(
          "rum-app",
        );
        expect(init?.headers?.[SESSION_REPLAY_RECORDER_KIND_HEADER]).toBe(
          MOBILE_RECORDER_KIND,
        );
        expect(
          init?.headers?.[SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER],
        ).toBe("com.example.checkout");
        expect(init?.headers).not.toHaveProperty("Origin");
        expect(init?.headers).not.toHaveProperty("origin");
        return response(200, enabledConfig());
      },
    );
    const validated: ValidatedStartOptions | null = validateStartOptions(
      startOptions({ fetch }),
    );
    expect(validated).not.toBeNull();
    const config: ResolvedReplayConfig = await fetchReplayConfig(validated!);
    expect(config.enabled).toBe(true);
    expect(fetch).toHaveBeenCalledWith(
      "https://oneuptime.example/telemetry/session-replay/v1/config",
      expect.objectContaining({ method: "GET" }),
    );
    expect(mobileRequestHeaders(validated!)).not.toHaveProperty("Origin");
  });

  test("sends an encoded user reference on config only for targeted capture", async () => {
    const observedUserRefs: Array<string | undefined> = [];
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (
        _url: string,
        init: NonNullable<Parameters<ReplayFetch>[1]> = {},
      ) => {
        observedUserRefs.push(init.headers?.[SESSION_REPLAY_USER_REF_HEADER]);
        return response(200, enabledConfig({ isTargeted: true }));
      },
    );
    const validated: ValidatedStartOptions = validateStartOptions(
      startOptions({ fetch, userRef: "jane+prod@例え.jp" }),
    )!;
    expect((await fetchReplayConfig(validated)).isTargeted).toBe(true);
    expect((await fetchReplayConfig(validated, true)).isTargeted).toBe(true);
    expect(observedUserRefs).toEqual([
      undefined,
      "jane%2Bprod%40%E4%BE%8B%E3%81%88.jp",
    ]);
    expect(mobileRequestHeaders(validated)).not.toHaveProperty(
      SESSION_REPLAY_USER_REF_HEADER,
    );
  });

  test("bypasses HTTP caches only for an explicit policy revalidation", async () => {
    const observedHeaders: Array<Record<string, string> | undefined> = [];
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (
        _url: string,
        init: NonNullable<Parameters<ReplayFetch>[1]> = {},
      ) => {
        observedHeaders.push(init.headers);
        return response(200, enabledConfig());
      },
    );
    const validated: ValidatedStartOptions = validateStartOptions(
      startOptions({ fetch }),
    )!;

    await fetchReplayConfig(validated);
    await fetchReplayConfig(validated, false, true);

    expect(observedHeaders[0]).not.toHaveProperty("Cache-Control");
    expect(observedHeaders[0]).not.toHaveProperty("Pragma");
    expect(observedHeaders[1]).toEqual(
      expect.objectContaining({
        "Cache-Control": "no-cache",
        Pragma: "no-cache",
      }),
    );
  });

  test("an unencodable user reference cannot break the policy fetch", async () => {
    const fetch: jest.MockedFunction<ReplayFetch> = jest.fn(
      async (
        _url: string,
        init: NonNullable<Parameters<ReplayFetch>[1]> = {},
      ) => {
        expect(init.headers).not.toHaveProperty(SESSION_REPLAY_USER_REF_HEADER);
        return response(200, enabledConfig());
      },
    );
    await expect(
      fetchReplayConfig(
        validateStartOptions(startOptions({ fetch, userRef: "user-\ud800" }))!,
        true,
      ),
    ).resolves.toEqual(expect.objectContaining({ enabled: true }));
  });

  test("reads the application's own signals, and none from a server without them", () => {
    expect(normalizeReplayConfig(enabledConfig()).frustrationSignals).toEqual({
      customSignals: [],
    });
    expect(
      normalizeReplayConfig(enabledConfig({ frustrationSignals: "nonsense" }))
        .frustrationSignals,
    ).toEqual({ customSignals: [] });

    const read: ResolvedReplayConfig = normalizeReplayConfig(
      enabledConfig({
        frustrationSignals: {
          rageClick: { isEnabled: false },
          customSignals: [
            {
              name: "  Checkout error  ",
              trigger: "page",
              match: " /checkout/error ",
              isFrustration: true,
            },
            {
              name: "Help opened",
              trigger: "event",
              match: "help_opened",
              isFrustration: false,
            },
            {
              name: "Declined",
              trigger: "error",
              match: "card declined",
            },
            /* A CSS selector means nothing on a native screen. */
            {
              name: "Disabled pay button",
              trigger: "click",
              match: "button.pay:disabled",
              isFrustration: true,
            },
          ],
        },
      }),
    );

    expect(read.frustrationSignals.customSignals).toEqual([
      {
        name: "Checkout error",
        trigger: "page",
        match: "/checkout/error",
        isFrustration: true,
      },
      {
        name: "Help opened",
        trigger: "event",
        match: "help_opened",
        isFrustration: false,
      },
      {
        name: "Declined",
        trigger: "error",
        match: "card declined",
        isFrustration: true,
      },
    ]);

    /* A closed policy carries no signals either. */
    expect(normalizeReplayConfig(null).frustrationSignals).toEqual({
      customSignals: [],
    });
  });

  /*
   * Issue #6629: whether the app sends product analytics events, and which
   * identify() traits they carry. Absent - a server from before them, or an
   * application with them off - reads as off, as does anything unreadable.
   */
  test("reads product analytics events as off unless the policy turns them on", () => {
    expect(normalizeReplayConfig(enabledConfig()).productAnalytics).toEqual({
      enabled: false,
      userPropertyKeys: [],
    });
    expect(normalizeReplayConfig(null).productAnalytics).toEqual({
      enabled: false,
      userPropertyKeys: [],
    });

    for (const productAnalytics of [
      "on",
      ["enabled"],
      { enabled: "true", userPropertyKeys: ["plan"] },
      { enabled: 1 },
    ]) {
      expect(
        normalizeReplayConfig(enabledConfig({ productAnalytics }))
          .productAnalytics.enabled,
      ).toBe(false);
    }

    expect(
      normalizeReplayConfig(
        enabledConfig({
          productAnalytics: {
            enabled: true,
            userPropertyKeys: [" plan ", "Plan", "role", 7, "", "__proto__"],
          },
        }),
      ).productAnalytics,
    ).toEqual({ enabled: true, userPropertyKeys: ["plan", "role"] });

    /* A closed policy sends nothing either, whatever it says of the events. */
    expect(
      normalizeReplayConfig(
        enabledConfig({
          enabled: false,
          productAnalytics: { enabled: true, userPropertyKeys: [] },
        }),
      ).enabled,
    ).toBe(false);
  });

  /*
   * Readable event properties (issue #7501): none unless the policy lists
   * some, read as the traits product analytics keeps are; a policy that
   * fails closed lists none.
   */
  test("reads the readable event property keys, and none unless the policy lists them", () => {
    expect(
      normalizeReplayConfig(enabledConfig()).readableEventPropertyKeys,
    ).toEqual([]);
    expect(
      normalizeReplayConfig(
        enabledConfig({
          readableEventPropertyKeys: [" step ", "step", "setup", "", 3],
        }),
      ).readableEventPropertyKeys,
    ).toEqual(["step", "setup"]);

    for (const hostile of ["step", 1, { step: true }, null]) {
      expect(
        normalizeReplayConfig(
          enabledConfig({ readableEventPropertyKeys: hostile }),
        ).readableEventPropertyKeys,
      ).toEqual([]);
    }

    expect(normalizeReplayConfig(null).readableEventPropertyKeys).toEqual([]);
  });

  test("always collapses server masking to strict mobile wireframes", () => {
    const config: ResolvedReplayConfig = normalizeReplayConfig(enabledConfig());
    expect(config.maskingMode).toBe(SessionReplayMaskingMode.MaskAllText);
  });

  test("fails closed on unknown consent/trigger/sample values and fetch errors", async () => {
    const normalized: ResolvedReplayConfig = normalizeReplayConfig(
      enabledConfig({
        consentMode: "FutureMode",
        captureTrigger: "FutureTrigger",
        samplePercentage: 101,
      }),
    );
    expect(normalized.consentMode).toBe(
      SessionReplayConsentMode.RequireExplicit,
    );
    expect(normalized.samplePercentage).toBe(0);

    const validated: ValidatedStartOptions | null = validateStartOptions(
      startOptions({
        fetch: jest.fn(async () => {
          throw new Error("offline");
        }),
      }),
    );
    expect((await fetchReplayConfig(validated!)).enabled).toBe(false);
  });

  test("settles fail-closed at the deadline when custom fetch ignores AbortSignal", async () => {
    jest.useFakeTimers();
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
    const pending: Promise<ReturnType<typeof normalizeReplayConfig>> =
      fetchReplayConfig(validateStartOptions(startOptions({ fetch }))!);
    for (
      let step: number = 0;
      step < 20 && fetch.mock.calls.length === 0;
      step += 1
    ) {
      await Promise.resolve();
    }
    expect(fetch).toHaveBeenCalledTimes(1);

    await jest.advanceTimersByTimeAsync(CONFIG_FETCH_TIMEOUT_MS);
    await expect(pending).resolves.toEqual(
      expect.objectContaining({
        enabled: false,
        disabledReason: "config-fetch-failed",
      }),
    );
    expect(requestSignal?.aborted).toBe(true);
    jest.useRealTimers();
  });

  /*
   * One status has several causes: a 403 is a key that is switched off, or
   * one of another app. The server's sentence says which.
   */
  test.each([
    [
      403,
      {
        error: "key-disabled",
        message: "This telemetry ingestion key has been disabled.",
        directive: "stop",
        reason: "key-disabled",
      },
      "This telemetry ingestion key has been disabled.",
    ],
    [
      403,
      { error: "This project has been blocked." },
      "This project has been blocked.",
    ],
    [403, { message: "<h1>Blocked</h1>" }, undefined],
    [403, { message: "x".repeat(257) }, undefined],
    [403, "Forbidden", undefined],
    [404, null, undefined],
  ])(
    "keeps the server's words of a policy refused with a %s: %j",
    async (status: number, body: unknown, message: string | undefined) => {
      const config: ReturnType<typeof normalizeReplayConfig> =
        await fetchReplayConfig(
          validateStartOptions(
            startOptions({
              fetch: jest.fn(async () => {
                return response(status, body);
              }),
            }),
          )!,
        );

      expect(config.enabled).toBe(false);
      expect(config.disabledReason).toBe(`config-http-${status}`);
      expect(config.disabledMessage).toBe(message);
    },
  );

  test("scrubs identifier-shaped route segments as well as query and fragment", () => {
    expect(sanitizeRoute("/users/alice%40example.com?token=private#x")).toBe(
      "/users/[redacted]",
    );
    expect(sanitizeRoute("/orders/123456789012/summary")).toBe(
      "/orders/[redacted]/summary",
    );
    expect(sanitizeRoute("/reset/550e8400-e29b-41d4-a716-446655440000")).toBe(
      "/reset/[redacted]",
    );
  });
});

/*
 * Offline mode's remembered policy: what an app launched without a
 * connection records under. Storage is not trusted, and the policy is only
 * ever as old as the offline delay.
 */
describe("remembered policy for offline launches", () => {
  const NAMESPACE: string = "v1-test";
  const NOW: number = 1_750_000_000_000;

  const enabled: () => ResolvedReplayConfig = (): ResolvedReplayConfig => {
    return normalizeReplayConfig(enabledConfig({ samplePercentage: 25 }));
  };

  test("round-trips an enabled policy", async () => {
    const storage: MemoryStorage = new MemoryStorage();

    await saveReplayConfig(storage, NAMESPACE, enabled(), NOW);

    expect(await loadCachedReplayConfig(storage, NAMESPACE, NOW + 1)).toEqual(
      enabled(),
    );
  });

  test("is never remembered as targeted", async () => {
    const storage: MemoryStorage = new MemoryStorage();

    await saveReplayConfig(
      storage,
      NAMESPACE,
      { ...enabled(), isTargeted: true },
      NOW,
    );

    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))?.isTargeted,
    ).toBe(false);
  });

  test("a disabled policy deletes the remembered one", async () => {
    const storage: MemoryStorage = new MemoryStorage();

    await saveReplayConfig(storage, NAMESPACE, enabled(), NOW);
    await saveReplayConfig(
      storage,
      NAMESPACE,
      normalizeReplayConfig(
        enabledConfig({ enabled: false, directive: "stop" }),
      ),
      NOW,
    );

    expect(storage.values.has(replayConfigCacheKey(NAMESPACE))).toBe(false);
    expect(await loadCachedReplayConfig(storage, NAMESPACE, NOW)).toBeNull();
  });

  test("expires after the offline delay, and never comes from the future", async () => {
    const storage: MemoryStorage = new MemoryStorage();

    await saveReplayConfig(storage, NAMESPACE, enabled(), NOW);

    expect(
      await loadCachedReplayConfig(
        storage,
        NAMESPACE,
        NOW + SESSION_REPLAY_MAX_OFFLINE_DELAY_MS,
      ),
    ).not.toBeNull();
    expect(
      await loadCachedReplayConfig(
        storage,
        NAMESPACE,
        NOW + SESSION_REPLAY_MAX_OFFLINE_DELAY_MS + 1,
      ),
    ).toBeNull();
    expect(
      await loadCachedReplayConfig(storage, NAMESPACE, NOW - 1),
    ).toBeNull();
  });

  test("re-validates what it reads, and fails closed on anything tampered", async () => {
    const storage: MemoryStorage = new MemoryStorage();
    const key: string = replayConfigCacheKey(NAMESPACE);

    for (const raw of [
      "not json",
      "{}",
      JSON.stringify({ savedAtUnixMs: NOW, config: null }),
      JSON.stringify({ savedAtUnixMs: "yesterday", config: enabled() }),
      JSON.stringify({
        savedAtUnixMs: NOW,
        config: { ...enabled(), enabled: false },
      }),
    ]) {
      storage.values.set(key, raw);
      expect(await loadCachedReplayConfig(storage, NAMESPACE, NOW)).toBeNull();
    }

    /* A tampered masking mode is collapsed back to strict wireframes. */
    storage.values.set(
      key,
      JSON.stringify({
        savedAtUnixMs: NOW,
        config: { ...enabled(), maskingMode: "MaskSensitiveInputsOnly" },
      }),
    );
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))?.maskingMode,
    ).toBe(SessionReplayMaskingMode.MaskAllText);
  });

  /*
   * Frustration signals (issue #6443): the application's own page, event
   * and error signals are part of the remembered policy, so an app launched
   * offline still detects them, and they are re-read like the rest of it.
   */
  test("remembers the application's own signals and re-reads them", async () => {
    const storage: MemoryStorage = new MemoryStorage();
    const withSignals: ResolvedReplayConfig = normalizeReplayConfig(
      enabledConfig({
        frustrationSignals: {
          customSignals: [
            {
              name: "Payment failed",
              trigger: "page",
              match: "/checkout/*/failed",
              isFrustration: true,
            },
          ],
        },
      }),
    );

    await saveReplayConfig(storage, NAMESPACE, withSignals, NOW);
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))
        ?.frustrationSignals,
    ).toEqual({
      customSignals: [
        {
          name: "Payment failed",
          trigger: "page",
          match: "/checkout/*/failed",
          isFrustration: true,
        },
      ],
    });

    /* A signal tampered with on the device is no signal. */
    storage.values.set(
      replayConfigCacheKey(NAMESPACE),
      JSON.stringify({
        savedAtUnixMs: NOW,
        config: {
          ...withSignals,
          frustrationSignals: {
            customSignals: [
              { name: "", trigger: "page", match: "/x" },
              { name: "Unanchored", trigger: "page", match: "checkout" },
              { name: "Unknown", trigger: "shake", match: "x" },
            ],
          },
        },
      }),
    );
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))
        ?.frustrationSignals,
    ).toEqual({ customSignals: [] });
  });

  /*
   * Product analytics (issue #6629): part of the remembered policy too, so
   * an app launched offline still counts its events, re-read like the rest.
   */
  test("remembers whether product analytics events are on, and their trait keys, and re-reads them", async () => {
    const storage: MemoryStorage = new MemoryStorage();
    const withAnalytics: ResolvedReplayConfig = normalizeReplayConfig(
      enabledConfig({
        productAnalytics: { enabled: true, userPropertyKeys: ["plan"] },
      }),
    );

    await saveReplayConfig(storage, NAMESPACE, withAnalytics, NOW);
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))?.productAnalytics,
    ).toEqual({ enabled: true, userPropertyKeys: ["plan"] });

    storage.values.set(
      replayConfigCacheKey(NAMESPACE),
      JSON.stringify({
        savedAtUnixMs: NOW,
        config: {
          ...withAnalytics,
          productAnalytics: { enabled: "yes", userPropertyKeys: "plan" },
        },
      }),
    );
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))?.productAnalytics,
    ).toEqual({ enabled: false, userPropertyKeys: [] });
  });

  test("remembers the readable event property keys, and a policy from before them reads none", async () => {
    const storage: MemoryStorage = new MemoryStorage();
    const withKeys: ResolvedReplayConfig = normalizeReplayConfig(
      enabledConfig({ readableEventPropertyKeys: ["step"] }),
    );

    await saveReplayConfig(storage, NAMESPACE, withKeys, NOW);
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))
        ?.readableEventPropertyKeys,
    ).toEqual(["step"]);

    const remembered: Record<string, unknown> = { ...withKeys };
    delete remembered["readableEventPropertyKeys"];

    storage.values.set(
      replayConfigCacheKey(NAMESPACE),
      JSON.stringify({ savedAtUnixMs: NOW, config: remembered }),
    );
    expect(
      (await loadCachedReplayConfig(storage, NAMESPACE, NOW))
        ?.readableEventPropertyKeys,
    ).toEqual([]);
  });

  test("forgets on request, and never throws when storage does", async () => {
    const storage: MemoryStorage = new MemoryStorage();

    await saveReplayConfig(storage, NAMESPACE, enabled(), NOW);
    await forgetReplayConfig(storage, NAMESPACE);
    expect(storage.values.size).toBe(0);

    const broken: MemoryStorage = new MemoryStorage();
    broken.getItem = async (): Promise<string | null> => {
      throw new Error("storage unavailable");
    };
    broken.setItem = async (): Promise<void> => {
      throw new Error("storage unavailable");
    };
    broken.removeItem = async (): Promise<void> => {
      throw new Error("storage unavailable");
    };

    await expect(
      saveReplayConfig(broken, NAMESPACE, enabled(), NOW),
    ).resolves.toBeUndefined();
    await expect(
      forgetReplayConfig(broken, NAMESPACE),
    ).resolves.toBeUndefined();
    expect(await loadCachedReplayConfig(broken, NAMESPACE, NOW)).toBeNull();
  });
});
