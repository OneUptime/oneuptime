import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import TwilioCallbacksUtil, {
  InstallationHealthTwilioCallbacks,
  MAX_TWILIO_CALLBACK_REASON_LENGTH,
  NOT_REACHING_MIN_UNANSWERED,
  TWILIO_CALLBACKS_NOT_REACHING_WORDS,
  TWILIO_CALLBACKS_REFUSED_WORDS,
  TWILIO_CALLBACK_KEYS,
  TwilioCallbackKey,
  TwilioCallbackKindReading,
  readTwilioCallbackReason,
} from "../../../Types/InstallationHealth/TwilioCallbacks";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { slugifyMarkdownHeading } from "../../../Server/Types/MarkdownSlugify";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * WHAT ONEUPTIME HEALTH SAYS OF TWILIO'S CALLBACKS (#12940).
 *
 * A callback refused - a proxy changed what Twilio signed, or HOST,
 * HTTP_PROTOCOL or the auth token changed since the send - is one finding
 * for its kind: how many in the last day, the last one's time and why,
 * never a token. It stays a day after the last refusal. Callbacks that
 * never arrive - SMS left at Sending, calls at Calling, ten or more of
 * them, and nothing heard since the newest - are one finding, until
 * something arrives again. Each is worth a look, and something to fix
 * while on-call calls go out through Twilio; a keypad press refused always
 * is.
 */

const READ_AT: string = "2026-12-04T12:00:00.000Z";
const HOUR_MS: number = 60 * 60 * 1000;

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const DOCS_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Docs/Content/en",
);
const HEADING_LINE: RegExp = /^#+ /;

// The reason TwilioWebhookSignature gives, its token already left out.
const KEYPAD_REASON: string =
  "Its X-Twilio-Signature does not match the one Twilio account AC…1111 makes for https://oneuptime.example.com/api/user-notification-log-timeline/call/gather-input/65f0?token=…: the request is not Twilio's, or a proxy on the way changed its host, protocol, path, query or body.";

const hoursBefore: (hours: number) => string = (hours: number): string => {
  return new Date(Date.parse(READ_AT) - hours * HOUR_MS).toISOString();
};

const kindOf: (
  kind: TwilioCallbackKey,
  reading?: Partial<TwilioCallbackKindReading>,
) => TwilioCallbackKindReading = (
  kind: TwilioCallbackKey,
  reading: Partial<TwilioCallbackKindReading> = {},
): TwilioCallbackKindReading => {
  return {
    kind: kind,
    refused: 0,
    lastRefusedAt: null,
    lastRefusalReason: null,
    lastAcceptedAt: null,
    ...reading,
  };
};

const callbacksOf: (
  data?: Partial<InstallationHealthTwilioCallbacks>,
) => InstallationHealthTwilioCallbacks = (
  data: Partial<InstallationHealthTwilioCallbacks> = {},
): InstallationHealthTwilioCallbacks => {
  return {
    kinds: TWILIO_CALLBACK_KEYS.map(
      (key: TwilioCallbackKey): TwilioCallbackKindReading => {
        return kindOf(key);
      },
    ),
    unanswered: {
      sms: 0,
      calls: 0,
      newestUnansweredAt: null,
      newestAnsweredAt: null,
    },
    isOnCallCallsInUse: false,
    readAt: READ_AT,
    ...data,
  };
};

// Callbacks that stopped arriving 2 hours ago: 12 SMS left at Sending.
const notReaching: (
  data?: Partial<InstallationHealthTwilioCallbacks>,
) => InstallationHealthTwilioCallbacks = (
  data: Partial<InstallationHealthTwilioCallbacks> = {},
): InstallationHealthTwilioCallbacks => {
  return callbacksOf({
    unanswered: {
      sms: 12,
      calls: 0,
      newestUnansweredAt: hoursBefore(2),
      newestAnsweredAt: hoursBefore(20),
    },
    ...data,
  });
};

// A server with nothing else to say.
const factsWith: (
  twilioCallbacks: InstallationHealthTwilioCallbacks | null | undefined,
  installKind?: ServerInstallKind,
) => InstallationHealthFacts = (
  twilioCallbacks: InstallationHealthTwilioCallbacks | null | undefined,
  installKind?: ServerInstallKind,
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "1.0.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    twilioCallbacks: twilioCallbacks,
    ...(installKind ? { installKind: installKind } : {}),
  };
};

const findingsOf: (
  twilioCallbacks: InstallationHealthTwilioCallbacks | null | undefined,
  installKind?: ServerInstallKind,
) => Array<InstallationHealthFinding> = (
  twilioCallbacks: InstallationHealthTwilioCallbacks | null | undefined,
  installKind?: ServerInstallKind,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(
    factsWith(twilioCallbacks, installKind),
  );
};

const readLocale: (locale: string) => Record<string, unknown> = (
  locale: string,
): Record<string, unknown> => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
};

describe("a kind of callback refused", () => {
  test("one keypad press refused: 'Twilio callbacks refused', with its kind and why, something to fix", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf(
      callbacksOf({
        kinds: [
          kindOf(TwilioCallbackKey.Keypad, {
            refused: 1,
            lastRefusedAt: hoursBefore(1),
            lastRefusalReason: KEYPAD_REASON,
          }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);

    const finding: InstallationHealthFinding = findings[0]!;

    expect(finding.id).toBe("twilio-callbacks-refused-keypad");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.title).toBe("Twilio callbacks refused");
    expect(finding.sentence).toBe(
      `OneUptime refused 1 keypad press from Twilio in the last day, the last on 2026-12-04 11:00 UTC, so responders who pressed 1 were not recorded as acknowledging and their pages went on escalating. It said: ${KEYPAD_REASON}`,
    );
    expect(finding.words).toBe(
      TWILIO_CALLBACKS_REFUSED_WORDS[TwilioCallbackKey.Keypad].words,
    );
    expect(finding.plurals).toEqual({
      refused: {
        count: 1,
        one: "{{count}} keypad press",
        other: "{{count}} keypad presses",
      },
    });
    expect(finding.times).toEqual({ time: hoursBefore(1) });
    expect(finding.guidePath).toBe(
      INSTALLATION_HEALTH_GUIDES.twilioCallbacksRefused,
    );
    expect(finding.fixSentence).toContain(
      "Check that every proxy between Twilio and OneUptime passes on the path, the query string, the body and the X-Twilio-Signature header unchanged, without a redirect",
    );
  });

  test("each kind is its own finding, keypad presses first, in the words of what its refusals stop", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf(
      callbacksOf({
        kinds: [
          kindOf(TwilioCallbackKey.SmsStatus, {
            refused: 52,
            lastRefusedAt: hoursBefore(3),
            lastRefusalReason: "It carries no X-Twilio-Signature header.",
          }),
          kindOf(TwilioCallbackKey.Keypad, {
            refused: 14,
            lastRefusedAt: hoursBefore(1),
            lastRefusalReason: "It carries no X-Twilio-Signature header.",
          }),
          kindOf(TwilioCallbackKey.CallStatus, {
            refused: 2,
            lastRefusedAt: hoursBefore(5),
            lastRefusalReason: "It carries no X-Twilio-Signature header.",
          }),
        ],
      }),
    );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      "twilio-callbacks-refused-keypad",
      "twilio-callbacks-refused-call-status",
      "twilio-callbacks-refused-sms-status",
    ]);
    expect(findings[1]!.sentence).toContain(
      "OneUptime refused 2 call statuses from Twilio in the last day",
    );
    expect(findings[1]!.sentence).toContain(
      "so it cannot tell whether those calls were answered",
    );
    expect(findings[2]!.sentence).toContain(
      "OneUptime refused 52 SMS delivery statuses from Twilio in the last day",
    );
    expect(findings[2]!.sentence).toContain("so those SMS stay at Sending");
  });

  test("worth a look - and something to fix for a call's while on-call calls go out through Twilio", () => {
    const refusedOf: (
      key: TwilioCallbackKey,
      isOnCallCallsInUse: boolean,
    ) => InstallationHealthLevel = (
      key: TwilioCallbackKey,
      isOnCallCallsInUse: boolean,
    ): InstallationHealthLevel => {
      return findingsOf(
        callbacksOf({
          kinds: [
            kindOf(key, {
              refused: 3,
              lastRefusedAt: hoursBefore(1),
              lastRefusalReason: "It carries no X-Twilio-Signature header.",
            }),
          ],
          isOnCallCallsInUse: isOnCallCallsInUse,
        }),
      )[0]!.level;
    };

    expect(refusedOf(TwilioCallbackKey.SmsStatus, false)).toBe(
      InstallationHealthLevel.Warn,
    );
    expect(refusedOf(TwilioCallbackKey.SmsStatus, true)).toBe(
      InstallationHealthLevel.Warn,
    );
    expect(refusedOf(TwilioCallbackKey.CallStatus, false)).toBe(
      InstallationHealthLevel.Warn,
    );
    expect(refusedOf(TwilioCallbackKey.CallStatus, true)).toBe(
      InstallationHealthLevel.Fix,
    );
    expect(refusedOf(TwilioCallbackKey.CallAnsweringMachine, true)).toBe(
      InstallationHealthLevel.Fix,
    );
    expect(refusedOf(TwilioCallbackKey.Keypad, false)).toBe(
      InstallationHealthLevel.Fix,
    );
  });

  test("clears a day after the last refusal - an acceptance since does not clear it", () => {
    const refusedAt: (hours: number) => InstallationHealthTwilioCallbacks = (
      hours: number,
    ): InstallationHealthTwilioCallbacks => {
      return callbacksOf({
        kinds: [
          kindOf(TwilioCallbackKey.SmsStatus, {
            refused: 4,
            lastRefusedAt: hoursBefore(hours),
            lastRefusalReason: "It carries no X-Twilio-Signature header.",
            lastAcceptedAt: hoursBefore(0.5),
          }),
        ],
      });
    };

    expect(findingsOf(refusedAt(23.9))).toHaveLength(1);
    expect(findingsOf(refusedAt(24))).toEqual([]);
    expect(findingsOf(refusedAt(30))).toEqual([]);
  });

  test("none refused, or the refusals not read, is nothing to say", () => {
    expect(findingsOf(callbacksOf())).toEqual([]);
    expect(findingsOf(callbacksOf({ kinds: null }))).toEqual([]);
    expect(findingsOf(null)).toEqual([]);
    expect(findingsOf(undefined)).toEqual([]);
  });

  test("a refusal with no reason kept says so", () => {
    const finding: InstallationHealthFinding = findingsOf(
      callbacksOf({
        kinds: [
          kindOf(TwilioCallbackKey.SmsStatus, {
            refused: 1,
            lastRefusedAt: hoursBefore(1),
          }),
        ],
      }),
    )[0]!;

    expect(finding.sentence).toContain("It said: Unknown reason.");
  });

  test("the fix names this install's settings", () => {
    const refused: InstallationHealthTwilioCallbacks = callbacksOf({
      kinds: [
        kindOf(TwilioCallbackKey.Keypad, {
          refused: 1,
          lastRefusedAt: hoursBefore(1),
          lastRefusalReason: "It carries no X-Twilio-Signature header.",
        }),
      ],
    });

    expect(
      findingsOf(refused, ServerInstallKind.DockerCompose)[0]!.fixSentence,
    ).toContain("HOST and HTTP_PROTOCOL in config.env name the address");
    expect(
      findingsOf(refused, ServerInstallKind.Kubernetes)[0]!.fixSentence,
    ).toContain("host and httpProtocol in your Helm values name the address");
    expect(findingsOf(refused)[0]!.fixSentence).toContain(
      "HOST and HTTP_PROTOCOL in config.env, or host and httpProtocol in your Helm values",
    );
  });
});

describe("callbacks that are not reaching the server", () => {
  test("12 SMS left at Sending, nothing since: 'Twilio callbacks are not reaching this server', worth a look", () => {
    const findings: Array<InstallationHealthFinding> =
      findingsOf(notReaching());

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe("twilio-callbacks-not-reaching");
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.title).toBe(
      "Twilio callbacks are not reaching this server",
    );
    expect(findings[0]!.sentence).toBe(
      "12 SMS sent in the last day got no delivery status from Twilio, the newest sent on 2026-12-04 10:00 UTC. SMS stay at Sending, and pressing 1 to acknowledge an on-call call does not work.",
    );
    expect(findings[0]!.fixSentence).toContain(
      "Make OneUptime reachable from the internet for Twilio's callbacks",
    );
    expect(findings[0]!.guidePath).toBe(
      INSTALLATION_HEALTH_GUIDES.twilioCallbacksNotReaching,
    );
  });

  test("something to fix while on-call calls go out through Twilio", () => {
    expect(
      findingsOf(notReaching({ isOnCallCallsInUse: true }))[0]!.level,
    ).toBe(InstallationHealthLevel.Fix);
  });

  test("calls alone, and SMS and calls, are said as such", () => {
    expect(
      findingsOf(
        notReaching({
          unanswered: {
            sms: 0,
            calls: 10,
            newestUnansweredAt: hoursBefore(1),
            newestAnsweredAt: null,
          },
        }),
      )[0]!.sentence,
    ).toBe(
      "10 calls placed in the last day got no status from Twilio, the newest placed on 2026-12-04 11:00 UTC. OneUptime cannot tell whether calls were answered, and pressing 1 to acknowledge an on-call call does not work.",
    );
    expect(
      findingsOf(
        notReaching({
          unanswered: {
            sms: 9,
            calls: 1,
            newestUnansweredAt: hoursBefore(1),
            newestAnsweredAt: null,
          },
        }),
      )[0]!.sentence,
    ).toBe(
      "9 SMS and 1 call sent in the last day got no status from Twilio, the newest sent on 2026-12-04 11:00 UTC. SMS stay at Sending, OneUptime cannot tell whether calls were answered, and pressing 1 to acknowledge an on-call call does not work.",
    );
  });

  test(`fewer than ${NOT_REACHING_MIN_UNANSWERED} waiting is nothing to say`, () => {
    expect(
      findingsOf(
        notReaching({
          unanswered: {
            sms: NOT_REACHING_MIN_UNANSWERED - 1,
            calls: 0,
            newestUnansweredAt: hoursBefore(1),
            newestAnsweredAt: null,
          },
        }),
      ),
    ).toEqual([]);
  });

  test("clears once callbacks arrive: an SMS sent later got its status", () => {
    expect(
      findingsOf(
        notReaching({
          unanswered: {
            sms: 12,
            calls: 0,
            newestUnansweredAt: hoursBefore(2),
            newestAnsweredAt: hoursBefore(0.2),
          },
        }),
      ),
    ).toEqual([]);
  });

  test("clears once callbacks arrive: Twilio called back since, accepted or refused", () => {
    const arrived: (
      reading: Partial<TwilioCallbackKindReading>,
    ) => Array<InstallationHealthFinding> = (
      reading: Partial<TwilioCallbackKindReading>,
    ): Array<InstallationHealthFinding> => {
      return findingsOf(
        notReaching({
          kinds: [kindOf(TwilioCallbackKey.SmsStatus, reading)],
        }),
      );
    };

    expect(arrived({ lastAcceptedAt: hoursBefore(1) })).toEqual([]);

    // A refusal says the callbacks arrive: it is the refusal that is said.
    expect(
      arrived({
        refused: 1,
        lastRefusedAt: hoursBefore(1),
        lastRefusalReason: "It carries no X-Twilio-Signature header.",
      }).map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual(["twilio-callbacks-refused-sms-status"]);

    // One that arrived before the newest SMS waiting says nothing of it.
    expect(arrived({ lastAcceptedAt: hoursBefore(3) })).toHaveLength(1);
  });

  test("with the refusals not read, the logs alone say it", () => {
    expect(findingsOf(notReaching({ kinds: null }))).toHaveLength(1);
  });

  test("the logs not read is nothing to say", () => {
    expect(findingsOf(notReaching({ unanswered: null }))).toEqual([]);
  });
});

describe("what was checked", () => {
  test("listed only when both the refusals and the logs were read", () => {
    const checked: (
      callbacks: InstallationHealthTwilioCallbacks | null,
    ) => boolean = (
      callbacks: InstallationHealthTwilioCallbacks | null,
    ): boolean => {
      return InstallationHealthUtil.getChecked(factsWith(callbacks)).includes(
        InstallationHealthCheck.TwilioCallbacks,
      );
    };

    expect(checked(callbacksOf())).toBe(true);
    expect(checked(callbacksOf({ kinds: null }))).toBe(false);
    expect(checked(callbacksOf({ unanswered: null }))).toBe(false);
    expect(checked(null)).toBe(false);
  });

  test("the answer, with both, reads back as it was written", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: factsWith(
        notReaching({
          kinds: [
            kindOf(TwilioCallbackKey.Keypad, {
              refused: 1,
              lastRefusedAt: hoursBefore(3),
              lastRefusalReason: KEYPAD_REASON,
            }),
          ],
          isOnCallCallsInUse: true,
        }),
      ),
      addressProof: null,
      checkedAt: READ_AT,
    });

    expect(answer.findings).toHaveLength(2);
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });
});

describe("the reasons kept", () => {
  test("on one line, cut to the longest kept", () => {
    expect(readTwilioCallbackReason("  It said\n  why.  ")).toBe(
      "It said why.",
    );
    expect(readTwilioCallbackReason("")).toBe(null);
    expect(readTwilioCallbackReason(42)).toBe(null);

    const long: string | null = readTwilioCallbackReason("x".repeat(2000));

    expect(long!.length).toBe(MAX_TWILIO_CALLBACK_REASON_LENGTH);
    expect(long!.endsWith("…")).toBe(true);
  });

  test("a kind is one Twilio calls back for", () => {
    expect(TwilioCallbacksUtil.isKey("keypad")).toBe(true);
    expect(TwilioCallbacksUtil.isKey("fax")).toBe(false);
  });
});

describe("the words, in every language the Admin Dashboard speaks", () => {
  const sentences: Array<string> = [
    INSTALLATION_HEALTH_WORDS[
      InstallationHealthFindingId.TwilioCallbacksRefused
    ].title,
    INSTALLATION_HEALTH_WORDS[
      InstallationHealthFindingId.TwilioCallbacksRefused
    ].fix,
    ...Object.values(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TwilioCallbacksRefused
      ].fixOn || {},
    ),
    INSTALLATION_HEALTH_WORDS[
      InstallationHealthFindingId.TwilioCallbacksNotReaching
    ].title,
    INSTALLATION_HEALTH_WORDS[
      InstallationHealthFindingId.TwilioCallbacksNotReaching
    ].fix,
    ...Object.values(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TwilioCallbacksNotReaching
      ].fixOn || {},
    ),
    ...Object.values(TWILIO_CALLBACKS_REFUSED_WORDS).map(
      (words: { words: string }): string => {
        return words.words;
      },
    ),
    TWILIO_CALLBACKS_NOT_REACHING_WORDS.sms,
    TWILIO_CALLBACKS_NOT_REACHING_WORDS.calls,
    TWILIO_CALLBACKS_NOT_REACHING_WORDS.both,
  ];
  const plurals: Array<{ one: string; other: string }> = [
    ...Object.values(TWILIO_CALLBACKS_REFUSED_WORDS),
    TWILIO_CALLBACKS_NOT_REACHING_WORDS.smsCount,
    TWILIO_CALLBACKS_NOT_REACHING_WORDS.callsCount,
  ];
  const locales: Array<string> = fs
    .readdirSync(LOCALES_DIR)
    .filter((file: string): boolean => {
      return file.endsWith(".json");
    })
    .map((file: string): string => {
      return file.replace(/\.json$/, "");
    });

  test("there are the 18 locales", () => {
    expect(locales).toHaveLength(18);
  });

  test.each(locales)("%s has each, with its placeholders", (locale: string) => {
    const words: Record<string, unknown> = readLocale(locale);

    for (const key of sentences) {
      expect({ locale, key, has: typeof words[key] }).toEqual({
        locale,
        key,
        has: "string",
      });
      expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
        getTemplatePlaceholders(key).sort(),
      );
    }

    for (const plural of plurals) {
      expect(typeof words[plural.other]).toBe("string");
      expect(typeof words[`${plural.other}_one`]).toBe("string");
    }
  });

  test("English says each as written", () => {
    const english: Record<string, unknown> = readLocale("en");

    for (const key of sentences) {
      expect(english[key]).toBe(key);
    }

    for (const plural of plurals) {
      expect(english[plural.other]).toBe(plural.other);
      expect(english[`${plural.other}_one`]).toBe(plural.one);
    }
  });
});

describe("the guides", () => {
  test.each([
    ["refused", INSTALLATION_HEALTH_GUIDES.twilioCallbacksRefused],
    ["not reaching", INSTALLATION_HEALTH_GUIDES.twilioCallbacksNotReaching],
  ])(
    "%s: a heading of the Twilio guide this server serves",
    (_name: string, guide: string) => {
      const [page, anchor] = guide.replace("/docs/", "").split("#");
      const markdown: string = fs.readFileSync(
        path.join(DOCS_DIR, `${page}.md`),
        "utf8",
      );
      const anchors: Array<string> = markdown
        .split("\n")
        .filter((line: string): boolean => {
          return HEADING_LINE.test(line);
        })
        .map((line: string): string => {
          return slugifyMarkdownHeading(line.replace(HEADING_LINE, "").trim());
        });

      expect(page).toBe("self-hosted/twilio-integration");
      expect(anchors).toContain(anchor);
    },
  );

  test("the refused finding's guide is the section about proxies and Twilio's signature, which says what each finding means and when it clears", () => {
    const markdown: string = fs.readFileSync(
      path.join(DOCS_DIR, "self-hosted/twilio-integration.md"),
      "utf8",
    );
    const section: string = markdown
      .split("\n## 3. Configure network access\n")[1]!
      .split("\n### Publish callbacks from a private deployment\n")[0]!;

    expect(section).toContain("`X-Twilio-Signature` header unchanged");
    expect(section).toContain(
      `"${INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.TwilioCallbacksRefused].title}" is one finding for each kind of callback OneUptime refused in the last day`,
    );
    expect(section).toContain("it clears a day after the last refusal");
    expect(section).toContain(
      `"${INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.TwilioCallbacksNotReaching].title}" says that ${NOT_REACHING_MIN_UNANSWERED} or more SMS and calls sent through Twilio in the last day have waited more than 30 minutes for their status`,
    );
    expect(section).toContain("It clears once callbacks arrive again.");
  });
});
