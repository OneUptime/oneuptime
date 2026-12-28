import PostgresCluster from "../../../AdminDashboard/Health/PostgresCluster";
import HealthOverview from "../../../AdminDashboard/Health/Overview";
import BackgroundQueues, {
  DELAYED_METRIC_INFO,
  SCHEDULED_METRIC_INFO,
} from "../../../AdminDashboard/Health/BackgroundQueues";
import { metricTooltipContent } from "../../../AdminDashboard/Health/HealthMetricTooltip";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  EnterpriseLicenseInstanceStatusPill,
  getLicenseLifecycle,
  LicenseLifecycle,
  LicenseStatusPill,
  SeatUsageMeter,
} from "../../../AdminDashboard/EnterpriseLicenses/Components/LicenseUtil";
import { withoutIsolateMarks } from "Common/Tests/Helpers/IsolateMarks";
import { JSONObject } from "Common/Types/JSON";
import OneUptimeDate from "Common/Types/Date";
import "@testing-library/jest-dom";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, test } from "@jest/globals";
import { withNumbersKeptWithUnits } from "Common/Types/NoBreakSpaces";

/*
 * WHAT THE ENTERPRISE ADMIN PAGES DREW AS WRITTEN, IN THE READER'S LANGUAGE (#8599).
 *
 * The Enterprise Edition's admin pages (ee/AdminDashboard) drew 204 texts
 * without a lookup: the PostgreSQL cluster page's column heads and empty
 * states, sentences glued from pieces ("· replay lag " + lag, "1 primary + "
 * + n + " standbys", "The " + extension + " extension is not available…"),
 * and a license's status, seats and instances' tooltips. Each read English
 * in every language, and a count in Latin digits on a Persian page.
 *
 * This draws the real PostgreSQL cluster page, with the server's answers
 * stood in, and the license pills and seat meter the license pages draw, in
 * English, German, Arabic and Persian, from the Admin Dashboard's own
 * locale files: each sentence reads whole in the language's words, its
 * counts in the language's forms and digits, and none of the English is
 * left. App/Tests/AdminDashboard/AdminOwnPagesDrawnAsWrittenGuard holds the
 * pages to drawing nothing as written.
 */

const mockApiGet: jest.Mock = jest.fn();

jest.mock("Common/UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return String(err);
      },
    },
  };
});

type Locale = Record<string, unknown>;

const LOCALES: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "packages/App/FeatureSet/AdminDashboard/src/Locales",
);

const readLocale: (language: string) => Locale = (language: string): Locale => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as Locale;
};

const ENGLISH: Locale = readLocale("en");

// A long language, and both read from the right.
const LANGUAGES: Array<string> = ["en", "de", "ar", "fa"];

const wordIn: (language: string, key: string) => string = (
  language: string,
  key: string,
): string => {
  const word: unknown = readLocale(language)[key];

  if (typeof word !== "string") {
    throw new Error(`${language} has no entry for ${key}`);
  }

  return word;
};

// A number in the reader's digits: Latin in Arabic, as OneUptime writes it.
const digits: (language: string, value: number) => string = (
  language: string,
  value: number,
): string => {
  return new Intl.NumberFormat(
    language === "ar" ? "ar-u-nu-latn" : language,
  ).format(value);
};

// Facts on one line: " · ", or " • " beside Persian's dot of a zero.
const separatorIn: (language: string) => string = (
  language: string,
): string => {
  return language === "fa" ? " • " : " · ";
};

const sentenceIn: (
  language: string,
  key: string,
  values: Record<string, string>,
) => string = (
  language: string,
  key: string,
  values: Record<string, string>,
): string => {
  // As the page's Translator sets it: a duration's figure held (#8770).
  let sentence: string = withNumbersKeptWithUnits(wordIn(language, key), key, {
    durationWords: true,
  });

  for (const [name, value] of Object.entries(values)) {
    sentence = sentence.split(`{{${name}}}`).join(value);
  }

  return sentence.split(" · ").join(separatorIn(language));
};

const pageText: () => string = (): string => {
  return withoutIsolateMarks(document.body.textContent || "");
};

// The words around each {{placeholder}} of `key`, each on the page.
const expectSentenceAround: (language: string, key: string) => void = (
  language: string,
  key: string,
): void => {
  const pieces: Array<string> = wordIn(language, key)
    .split(/\{\{[^{}]+\}\}/)
    .map((piece: string): string => {
      return piece.trim();
    })
    .filter((piece: string): boolean => {
      return piece.length > 0;
    });

  for (const piece of pieces) {
    expect({ key, piece, drawn: pageText().includes(piece) }).toEqual({
      key,
      piece,
      drawn: true,
    });
  }
};

const expectNoEnglishOf: (language: string, keys: Array<string>) => void = (
  language: string,
  keys: Array<string>,
): void => {
  if (language === "en") {
    return;
  }

  const text: string = pageText();

  for (const key of keys) {
    const english: string = String(ENGLISH[key]);

    if (wordIn(language, key) === english) {
      continue;
    }

    expect({ key, english: text.includes(english) }).toEqual({
      key,
      english: false,
    });
  }
};

const instanceFor: (language: string) => Promise<i18n> = async (
  language: string,
): Promise<i18n> => {
  const instance: i18n = createInstance();

  await instance.init({
    lng: language,
    fallbackLng: "en",
    resources: {
      en: { translation: ENGLISH },
      [language]: { translation: readLocale(language) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
};

const drawIn: (
  language: string,
  element: ReactElement,
) => Promise<void> = async (
  language: string,
  element: ReactElement,
): Promise<void> => {
  render(
    <I18nextProvider i18n={await instanceFor(language)}>
      {element}
    </I18nextProvider>,
  );
};

// A primary with one streaming standby and a slot; two sessions blocked.
const CLUSTER: JSONObject = {
  connected: true,
  clusterName: "pg-main",
  role: "primary",
  isInRecovery: false,
  serverVersion: "16.2",
  uptimeSeconds: 3 * 86400,
  databaseSizeInBytes: 1073741824,
  replication: [
    {
      applicationName: "standby-1",
      clientAddr: "10.0.0.2",
      state: "streaming",
      syncState: "async",
      replayLagSeconds: 2,
      bytesBehind: 2048,
    },
  ],
  replicationSlots: [
    {
      slotName: "slot_a",
      slotType: "physical",
      active: true,
      walStatus: "reserved",
      retainedBytes: 4096,
    },
  ],
  connections: {
    maxConnections: 100,
    total: 20,
    active: 5,
    idle: 10,
    idleInTransaction: 1,
    waitingOnLock: 2,
    blocked: 2,
    longestTransactionSeconds: 30,
  },
  database: {
    cacheHitRatio: 99.5,
    xactCommit: 1000,
    xactRollback: 3,
    tempFiles: 2,
    tempBytes: 1024,
    deadlocks: 0,
  },
  wraparound: { maxXidAge: 1000000 },
  topTablesByDeadTuples: [
    { name: "public.Log", deadTuples: 500, lastAutovacuum: null },
  ],
  topTablesBySize: [],
};

const ACTIVITY: JSONObject = {
  connected: true,
  blockedSessions: [
    {
      blockedPid: 4242,
      blockedUser: "app",
      blockedForSeconds: 12,
      blockedQuery: "UPDATE monitor SET name = $1",
      blockingPid: 4141,
      blockingUser: "migrate",
      blockingState: "idle in transaction",
      blockingQuery: "ALTER TABLE monitor ADD COLUMN x int",
    },
  ],
  activeQueries: [],
  vacuumProgress: [],
  statementsAvailable: false,
  topStatements: [],
};

// PostgreSQL up, ClickHouse down, three of four queues healthy, 12 jobs failed.
const OVERVIEW: JSONObject = {
  summary: {
    postgres: { connected: true, databaseSizeInBytes: 1073741824 },
    clickhouse: { connected: false },
    redis: { connected: true, usedMemoryInBytes: 1048576 },
    queues: {
      totalQueues: 4,
      healthyQueues: 3,
      failingQueues: 1,
      unavailableQueues: 0,
      failedJobs: 12,
      delayedJobs: 3,
      scheduledJobs: 140,
    },
  },
};

afterEach(() => {
  cleanup();
  mockApiGet.mockReset();
});

const serve: () => void = (): void => {
  mockApiGet.mockImplementation(async (...args: Array<unknown>) => {
    const url: string = String((args[0] as { url: unknown }).url);

    if (url.includes("/admin/health/postgres-activity")) {
      return { data: ACTIVITY };
    }

    if (url.includes("/admin/health/overview")) {
      return { data: OVERVIEW };
    }

    return { data: CLUSTER };
  });
};

describe.each(LANGUAGES)(
  "Health > PostgreSQL cluster, in %s",
  (language: string) => {
    test("the cluster line, the standby and the slot read as the language's sentences", async () => {
      serve();
      await drawIn(language, <PostgresCluster />);

      await waitFor(() => {
        expect(pageText()).toContain("pg-main");
      });

      // "Cluster pg-main · 1 primary + 1 standby · pg 16.2 · up 3d".
      expectSentenceAround(language, "Cluster {{cluster}}");
      expect(pageText()).toContain(
        sentenceIn(language, "1 primary + {{count}} standbys_one", {
          count: digits(language, 1),
        }),
      );
      expect(pageText()).toContain(
        sentenceIn(language, "replay lag {{lag}}", { lag: "2.0s" }),
      );
      expect(pageText()).toContain(
        sentenceIn(language, "{{size}} behind", { size: "2.0\u00A0KB" }),
      );
      expect(pageText()).toContain(
        sentenceIn(language, "retains {{size}}", { size: "4.0\u00A0KB" }),
      );

      // Two sessions blocked: one sentence, its count in the language's digits.
      expect(pageText()).toContain(
        sentenceIn(language, "{{count}} sessions blocked waiting on a lock.", {
          count: digits(language, 2),
        }),
      );

      expectNoEnglishOf(language, [
        "replay lag {{lag}}",
        "retains {{size}}",
        "{{count}} sessions blocked waiting on a lock.",
      ]);

      if (language !== "en") {
        expect(pageText()).not.toContain("1 primary +");
        expect(pageText()).not.toContain("blocked waiting on a lock");
      }
    });

    test("live activity's blocked session and the statements notice read in the language", async () => {
      serve();
      await drawIn(language, <PostgresCluster />);

      await waitFor(() => {
        expect(pageText()).toContain("(migrate)");
      });

      expect(
        screen.getAllByText(wordIn(language, "Blocked sessions")).length,
      ).toBeGreaterThan(0);
      expectSentenceAround(language, "blocked by PID {{pid}}");
      expect(pageText()).toContain("(migrate)");

      // pg_stat_statements' names and command stay as PostgreSQL spells them.
      expectSentenceAround(
        language,
        "The {{extension}} extension is not available on this instance. Add it to {{setting}}, restart PostgreSQL, then run {{command}} to unlock cumulative query statistics.",
      );
      expect(pageText()).toContain("CREATE EXTENSION pg_stat_statements;");
      expect(pageText()).toContain("shared_preload_libraries");

      expectNoEnglishOf(language, ["Blocked sessions", "Running queries"]);

      if (language !== "en") {
        expect(pageText()).not.toContain("extension is not available");
      }
    });
  },
);

describe.each(LANGUAGES)("Health > Overview, in %s", (language: string) => {
  test("each tile's line reads in the language, its counts in the language's forms (#8636)", async () => {
    serve();
    await drawIn(language, <HealthOverview />);

    await waitFor(() => {
      expect(pageText()).toContain(
        sentenceIn(language, "Database {{size}}", { size: "1.0\u00A0GB" }),
      );
    });

    // ClickHouse does not answer (#13561).
    expect(pageText()).toContain(wordIn(language, "Unreachable"));
    expect(pageText()).toContain(
      sentenceIn(language, "{{healthy}}/{{count}} queues healthy", {
        healthy: digits(language, 3),
        count: digits(language, 4),
      }),
    );
    expect(pageText()).toContain(
      sentenceIn(language, "{{count}} failed jobs", {
        count: digits(language, 12),
      }),
    );
    expect(pageText()).toContain(
      sentenceIn(language, "{{count}} delayed jobs", {
        count: digits(language, 3),
      }),
    );

    // Each tile's title too (#12803), and their heading (#13561).
    expect(pageText()).toContain(wordIn(language, "Background Queues"));
    expect(pageText()).toContain(wordIn(language, "Components"));

    if (language !== "en") {
      expect(pageText()).not.toContain("Unreachable");
      expect(pageText()).not.toContain("queues healthy");
      expect(pageText()).not.toContain("Background Queues");
      expect(pageText()).not.toContain("Components");
      expect(pageText()).not.toContain("delayed jobs");
    }
  });
});

// A tooltip's explanation, drawn as the health pages draw it (#8677).
const SLOTS_EXPLAINED: string =
  "Named slots that make the primary retain WAL until a consumer (a standby or logical subscriber) has read it. Inactive slots can pile up WAL and fill the disk; a 'lost' slot has already dropped WAL a consumer still needed.";

const SlotsTooltip: () => ReactElement = (): ReactElement => {
  return metricTooltipContent(
    { title: "Replication slots", body: SLOTS_EXPLAINED },
    useTranslator(),
  );
};

describe.each(LANGUAGES)(
  "Health > a metric's tooltip, in %s",
  (language: string) => {
    test("its title and its explanation read in the language", async () => {
      await drawIn(language, <SlotsTooltip />);

      expect(pageText()).toContain(wordIn(language, "Replication slots"));
      expect(pageText()).toContain(wordIn(language, SLOTS_EXPLAINED));

      if (language !== "en") {
        expect(pageText()).not.toContain("Named slots that make the primary");
      }
    });
  },
);

const DelayedTooltip: () => ReactElement = (): ReactElement => {
  return metricTooltipContent(DELAYED_METRIC_INFO, useTranslator());
};

const ScheduledTooltip: () => ReactElement = (): ReactElement => {
  return metricTooltipContent(SCHEDULED_METRIC_INFO, useTranslator());
};

describe.each(LANGUAGES)(
  "Health > Background queues, in %s",
  (language: string) => {
    test("draws separated Delayed and Scheduled counts, subtitles, and tooltips in the reader's language (#11924, #12024, #13006)", async () => {
      await drawIn(
        language,
        <div>
          <BackgroundQueues
            queues={[
              {
                name: "Workflow",
                waiting: 0,
                active: 1,
                completed: 42,
                failed: 0,
                delayed: 11,
                scheduled: 1,
                repeatable: 1,
                total: 55,
                error: false,
              },
              {
                name: "Worker",
                waiting: 0,
                active: 1,
                completed: 100,
                failed: 0,
                delayed: 0,
                scheduled: 127,
                repeatable: 127,
                total: 228,
                error: false,
              },
              {
                name: "Telemetry",
                waiting: 3,
                active: 2,
                completed: 100,
                failed: 0,
                delayed: 0,
                scheduled: 0,
                repeatable: 0,
                total: 105,
                error: false,
              },
            ]}
            isRefreshing={false}
            onRefresh={() => {
              return undefined;
            }}
          />
          <DelayedTooltip />
          <ScheduledTooltip />
        </div>,
      );

      // Separated Delayed and Scheduled labels, KPI counts, filter pill, and subtitles.
      expect(pageText()).toContain(wordIn(language, "Delayed"));
      expect(pageText()).toContain(wordIn(language, "Scheduled"));
      expect(pageText()).toContain(digits(language, 11));
      expect(pageText()).toContain(digits(language, 128));
      expect(pageText()).toContain(
        sentenceIn(language, "Retries & deferred in {{count}} queues_one", {
          count: digits(language, 1),
        }),
      );
      expect(pageText()).toContain(
        sentenceIn(language, "Cron schedules in {{count}} queues", {
          count: digits(language, 2),
        }),
      );
      expect(pageText()).toContain(
        sentenceIn(language, "Delayed ({{count}})", {
          count: digits(language, 1),
        }),
      );
      expect(pageText()).toContain(wordIn(language, DELAYED_METRIC_INFO.body));
      expect(pageText()).toContain(
        wordIn(language, SCHEDULED_METRIC_INFO.body),
      );

      if (language !== "en") {
        expect(pageText()).not.toContain("Retries & deferred in");
        expect(pageText()).not.toContain("Cron schedules in");
        expect(pageText()).not.toContain("Jobs waiting for a future run time");
        expect(pageText()).not.toContain(
          "Recurring cron and repeatable job schedules",
        );
      }
    });
  },
);

describe.each(LANGUAGES)("Enterprise licenses, in %s", (language: string) => {
  test("a license's status reads in the language, its days in the language's forms", async () => {
    // Five days and an hour away: five whole days, however long the render takes.
    const expiresAt: Date = OneUptimeDate.addRemoveHours(
      OneUptimeDate.addRemoveDays(OneUptimeDate.getCurrentDate(), 5),
      1,
    );
    const lifecycle: LicenseLifecycle | null = getLicenseLifecycle(
      expiresAt,
      30,
    );

    await drawIn(
      language,
      <div>
        <LicenseStatusPill expiresAt={expiresAt} reminderDays={30} />
      </div>,
    );

    expect(lifecycle?.state).toBe("expiring-soon");
    expect(pageText()).toContain(
      sentenceIn(language, "Expires in {{count}} days", {
        count: digits(language, lifecycle?.daysUntilExpiry || 0),
      }),
    );

    if (language !== "en") {
      expect(pageText()).not.toContain("Expires in");
    }
  });

  test("the seat meter's count and the over-limit note read in the language", async () => {
    await drawIn(
      language,
      <div>
        <SeatUsageMeter currentUserCount={160} userLimit={150} />
        <SeatUsageMeter currentUserCount={4} userLimit={0} />
      </div>,
    );

    expect(pageText()).toContain(
      sentenceIn(language, "/ {{count}} users", {
        count: digits(language, 150),
      }),
    );
    expect(pageText()).toContain(
      sentenceIn(language, "{{count}} over", { count: digits(language, 10) }),
    );
    expect(pageText()).toContain(
      sentenceIn(language, "{{count}} users · no limit", {
        count: digits(language, 4),
      }),
    );

    if (language !== "en") {
      expect(pageText()).not.toContain("users");
      expect(pageText()).not.toContain("no limit");
    }
  });

  test("an instance's activity pill reads in the language", async () => {
    await drawIn(
      language,
      <div>
        <EnterpriseLicenseInstanceStatusPill
          instance={{} as never}
          isActive={true}
        />
      </div>,
    );

    expect(screen.getByText(wordIn(language, "Active"))).toBeVisible();
  });
});
