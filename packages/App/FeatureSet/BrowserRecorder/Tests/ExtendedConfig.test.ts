import { LoaderConfig } from "../src/Config";
import {
  ExtendedReplayConfig,
  readExtendedConfig,
} from "../src/ExtendedConfig";
import {
  SessionReplayFrustrationSignalsConfig,
  getDefaultSessionReplayFrustrationSettings,
  toSessionReplayFrustrationSignalsConfig,
} from "Common/Types/Rum/SessionReplayFrustrationSignals";
import { SESSION_REPLAY_NO_PAGE_RECORDED } from "Common/Types/Rum/SessionReplayPageRules";

/*
 * The artifact-side normaliser for config fields the loader passes through
 * UNVALIDATED. Everything here is a hostile-input test in disguise: the
 * source object is whatever the server (or a man-in-the-middle the SRI
 * pin failed to stop) put on the wire, and every wrong shape must resolve
 * to the feature-OFF default rather than to a crash or an always-fires
 * comparison.
 *
 * The one deliberate exception is captureWebVitals: informational, at
 * most five events per page, wanted on every recording - so it is ON
 * unless the server says a literal false.
 */

/*
 * What counts as frustration is the other exception: absent means the
 * built-in rules every recorder before it detected, never no detection.
 */
const BUILT_IN_FRUSTRATION: SessionReplayFrustrationSignalsConfig =
  toSessionReplayFrustrationSignalsConfig(
    getDefaultSessionReplayFrustrationSettings(),
  );

const DEFAULTS: ExtendedReplayConfig = {
  tracePropagationOrigins: [],
  sameOriginTracePropagation: false,
  lcpBudgetMs: 0,
  longTaskBudgetMs: 0,
  slowRequestBudgetMs: 0,
  captureWebVitals: true,
  isTargeted: false,
  frustrationSignals: BUILT_IN_FRUSTRATION,
  // Every page, as every recorder before page rules recorded (#7502).
  pageRules: { recordOnly: [], neverRecord: [] },
  // No property readable under Mask all text: every value masked (#7501).
  readableEventPropertyKeys: [],
  sessionReplayDisabledDetail: null,
  budgetResetsAt: null,
};

function configWithRaw(raw: unknown): LoaderConfig {
  return { raw: raw } as unknown as LoaderConfig;
}

describe("readExtendedConfig", (): void => {
  it("reads well-formed values from the raw passthrough", (): void => {
    expect(
      readExtendedConfig(
        configWithRaw({
          tracePropagationOrigins: ["https://api.example.com"],
          sameOriginTracePropagation: true,
          lcpBudgetMs: 4000,
          longTaskBudgetMs: 200,
          slowRequestBudgetMs: 5000,
          captureWebVitals: false,
          isTargeted: true,
          sessionReplayDisabledDetail: "app-monthly-budget-exhausted",
          budgetResetsAt: "2026-10-01T00:00:00.000Z",
        }),
      ),
    ).toEqual({
      tracePropagationOrigins: ["https://api.example.com"],
      sameOriginTracePropagation: true,
      lcpBudgetMs: 4000,
      longTaskBudgetMs: 200,
      slowRequestBudgetMs: 5000,
      captureWebVitals: false,
      isTargeted: true,
      frustrationSignals: BUILT_IN_FRUSTRATION,
      pageRules: { recordOnly: [], neverRecord: [] },
      readableEventPropertyKeys: [],
      sessionReplayDisabledDetail: "app-monthly-budget-exhausted",
      budgetResetsAt: "2026-10-01T00:00:00.000Z",
    });
  });

  /*
   * Page rules (issue #7502): absent is every page, as before; there but
   * unreadable is no page, because a privacy setting this build cannot read
   * must never record more than it would have.
   */
  describe("pageRules", (): void => {
    it("reads both lists, trimmed and each pattern once", (): void => {
      expect(
        readExtendedConfig(
          configWithRaw({
            pageRules: {
              recordOnly: ["/checkout*", " /checkout* ", "/cart"],
              neverRecord: ["/checkout/card*"],
            },
          }),
        ).pageRules,
      ).toEqual({
        recordOnly: ["/checkout*", "/cart"],
        neverRecord: ["/checkout/card*"],
      });
    });

    it("records every page when the field is absent or empty", (): void => {
      for (const absent of [
        {},
        { pageRules: null },
        { pageRules: { recordOnly: [], neverRecord: [] } },
      ]) {
        expect(readExtendedConfig(configWithRaw(absent)).pageRules).toEqual({
          recordOnly: [],
          neverRecord: [],
        });
      }
    });

    it("records no page when the field is there but cannot be read (fails closed)", (): void => {
      for (const hostile of [
        "never",
        7,
        true,
        ["/admin"],
        { neverRecord: "/admin" },
        { recordOnly: ["/checkout", 3] },
      ]) {
        expect(
          readExtendedConfig(configWithRaw({ pageRules: hostile })).pageRules,
        ).toEqual(SESSION_REPLAY_NO_PAGE_RECORDED);
      }
    });
  });

  /*
   * Readable event properties (issue #7501): none unless the server lists
   * some, read as the traits product analytics keeps are.
   */
  describe("readableEventPropertyKeys", (): void => {
    it("reads the listed keys, trimmed and each once", (): void => {
      expect(
        readExtendedConfig(
          configWithRaw({
            readableEventPropertyKeys: [" step ", "step", "setup", "", 4],
          }),
        ).readableEventPropertyKeys,
      ).toEqual(["step", "setup"]);
    });

    it("is none when absent or not a list", (): void => {
      for (const hostile of [undefined, null, "step", 1, { step: true }]) {
        expect(
          readExtendedConfig(
            configWithRaw({ readableEventPropertyKeys: hostile }),
          ).readableEventPropertyKeys,
        ).toEqual([]);
      }
    });
  });

  /*
   * A cached pre-Wave-4 loader stub hands the artifact a config with no
   * raw passthrough at all. That must mean "these features are off", not
   * an exception during bootstrap.
   */
  it("defaults every trigger OFF (and vitals ON) when there is no raw passthrough", (): void => {
    expect(readExtendedConfig({} as unknown as LoaderConfig)).toEqual(DEFAULTS);
    expect(readExtendedConfig(null)).toEqual(DEFAULTS);
    expect(readExtendedConfig(undefined)).toEqual(DEFAULTS);
  });

  it("defaults every trigger OFF (and vitals ON) when raw omits the fields", (): void => {
    expect(readExtendedConfig(configWithRaw({}))).toEqual(DEFAULTS);
  });

  it("falls back to the config object itself when raw is absent", (): void => {
    const config: LoaderConfig = {
      tracePropagationOrigins: ["https://api.example.com"],
      lcpBudgetMs: 1500,
      isTargeted: true,
    } as unknown as LoaderConfig;

    const result: ExtendedReplayConfig = readExtendedConfig(config);

    expect(result.tracePropagationOrigins).toEqual(["https://api.example.com"]);
    expect(result.lcpBudgetMs).toBe(1500);
    expect(result.isTargeted).toBe(true);
  });

  describe("budget normalisation", (): void => {
    it("treats zero, negative, NaN, Infinity and wrong types as OFF", (): void => {
      for (const hostile of [
        0,
        -1,
        -0.5,
        NaN,
        Infinity,
        -Infinity,
        "4000",
        true,
        null,
        undefined,
        {},
        [],
      ]) {
        const result: ExtendedReplayConfig = readExtendedConfig(
          configWithRaw({
            lcpBudgetMs: hostile,
            longTaskBudgetMs: hostile,
            slowRequestBudgetMs: hostile,
          }),
        );

        expect(result.lcpBudgetMs).toBe(0);
        expect(result.longTaskBudgetMs).toBe(0);
        expect(result.slowRequestBudgetMs).toBe(0);
      }
    });

    it("keeps positive fractional budgets as-is", (): void => {
      expect(
        readExtendedConfig(configWithRaw({ lcpBudgetMs: 0.5 })).lcpBudgetMs,
      ).toBe(0.5);
    });
  });

  describe("origin list normalisation", (): void => {
    it("drops non-arrays entirely", (): void => {
      for (const hostile of ["https://x.com", 42, {}, null, true]) {
        expect(
          readExtendedConfig(
            configWithRaw({ tracePropagationOrigins: hostile }),
          ).tracePropagationOrigins,
        ).toEqual([]);
      }
    });

    it("keeps only non-empty strings from a mixed array", (): void => {
      expect(
        readExtendedConfig(
          configWithRaw({
            tracePropagationOrigins: [
              "https://a.example.com",
              "",
              7,
              null,
              { origin: "https://evil.example.com" },
              "https://b.example.com",
            ],
          }),
        ).tracePropagationOrigins,
      ).toEqual(["https://a.example.com", "https://b.example.com"]);
    });
  });

  describe("captureWebVitals", (): void => {
    /*
     * Vitals are independent of the budgets: a server that configured no
     * budget at all (the fresh-install case) still gets them, and a
     * server too old to know the field cannot switch them off by
     * omission.
     */
    it("is ON when the field is absent, whatever the budgets say", (): void => {
      expect(
        readExtendedConfig(configWithRaw({ lcpBudgetMs: 0 })).captureWebVitals,
      ).toBe(true);
      expect(
        readExtendedConfig(configWithRaw({ lcpBudgetMs: 2500 }))
          .captureWebVitals,
      ).toBe(true);
    });

    it("is OFF only on a literal false", (): void => {
      expect(
        readExtendedConfig(configWithRaw({ captureWebVitals: false }))
          .captureWebVitals,
      ).toBe(false);

      for (const notFalse of ["false", 0, null, "", "no", {}]) {
        expect(
          readExtendedConfig(configWithRaw({ captureWebVitals: notFalse }))
            .captureWebVitals,
        ).toBe(true);
      }
    });

    it("leaves the budgets at 0 = off regardless", (): void => {
      const result: ExtendedReplayConfig = readExtendedConfig(
        configWithRaw({ captureWebVitals: true }),
      );

      expect(result.lcpBudgetMs).toBe(0);
      expect(result.longTaskBudgetMs).toBe(0);
      expect(result.slowRequestBudgetMs).toBe(0);
    });
  });

  /*
   * The server always sends an explicit boolean for the same-origin
   * switch - the policy value, or false in the disabled response - so a
   * missing or malformed value can only mean a server or stub too old to
   * know it, and that must not start adding headers to the page's
   * requests.
   */
  describe("sameOriginTracePropagation", (): void => {
    it("is ON only for a literal true", (): void => {
      expect(
        readExtendedConfig(configWithRaw({ sameOriginTracePropagation: true }))
          .sameOriginTracePropagation,
      ).toBe(true);
    });

    it("is OFF when absent, false or any other shape (fails closed)", (): void => {
      expect(
        readExtendedConfig(configWithRaw({})).sameOriginTracePropagation,
      ).toBe(false);

      for (const hostile of [
        false,
        "true",
        1,
        {},
        [],
        null,
        undefined,
        "yes",
      ]) {
        expect(
          readExtendedConfig(
            configWithRaw({ sameOriginTracePropagation: hostile }),
          ).sameOriginTracePropagation,
        ).toBe(false);
      }
    });

    it("is read from the config object itself when raw is absent", (): void => {
      expect(
        readExtendedConfig({
          sameOriginTracePropagation: true,
        } as unknown as LoaderConfig).sameOriginTracePropagation,
      ).toBe(true);
    });
  });

  describe("isTargeted", (): void => {
    it("requires a literal true", (): void => {
      for (const hostile of ["true", 1, {}, [], "yes", null]) {
        expect(
          readExtendedConfig(configWithRaw({ isTargeted: hostile })).isTargeted,
        ).toBe(false);
      }
    });
  });

  describe("frustrationSignals", (): void => {
    it("reads the application's rules and its own signals", (): void => {
      const sent: SessionReplayFrustrationSignalsConfig = {
        rageClick: {
          isEnabled: true,
          clickCount: 5,
          windowMs: 2000,
          radiusPx: 50,
          ignoreSelectors: [".stepper"],
        },
        deadClick: { isEnabled: false, timeoutMs: 3000, ignoreSelectors: [] },
        errorClick: { isEnabled: true, windowMs: 500 },
        refreshRage: { isEnabled: true, reloadCount: 4, windowSeconds: 30 },
        customSignals: [
          {
            name: "Payment failed",
            trigger: "event",
            match: "payment_failed",
            isFrustration: true,
          },
        ],
      };

      expect(
        readExtendedConfig(configWithRaw({ frustrationSignals: sent }))
          .frustrationSignals,
      ).toEqual(sent);
    });

    it("is the built-in rules for anything that is not the settings object", (): void => {
      for (const hostile of ["x", 1, [], null, true]) {
        expect(
          readExtendedConfig(configWithRaw({ frustrationSignals: hostile }))
            .frustrationSignals,
        ).toEqual(BUILT_IN_FRUSTRATION);
      }
    });

    it("pulls a number from a hostile server back inside its range", (): void => {
      expect(
        readExtendedConfig(
          configWithRaw({
            frustrationSignals: { deadClick: { timeoutMs: 1 } },
          }),
        ).frustrationSignals.deadClick.timeoutMs,
      ).toBe(500);
    });
  });
});
