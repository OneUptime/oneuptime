import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > CAPACITY (#capacity): what this server is about to run
 * out of. One line a limit - its name and state, what was measured, where
 * its limit is, and the setting that gives it more room, drawn as it is
 * typed - read from GET /admin/health/capacity, on every edition, with
 * nothing to set up. A read that fails says so rather than drawing
 * nothing, and every word reads in the reader's language.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  const actual: { getFriendlyMessage: (err: unknown) => string } =
    jest.requireActual<{
      default: { getFriendlyMessage: (err: unknown) => string };
    }>("../../../UI/Utils/API/API").default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

// A self-hosted server, whatever config.env says.
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

import HealthCapacity, {
  CAPACITY_COPY,
  CapacityChecks,
  INSTANCE_CAPACITY_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Capacity";
import { CAPACITY_TREND_COPY } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/CapacityTrend";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_FORECASTS,
  INSTANCE_CAPACITY_LIMITS,
  INSTANCE_CAPACITY_MEASURES,
  INSTANCE_CAPACITY_QUEUES,
  INSTANCE_CAPACITY_SETTINGS,
  INSTANCE_CAPACITY_STATES,
  INSTANCE_CAPACITY_TITLES,
  INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  InstanceCapacityState,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  InstanceCapacityForecastBasis,
  InstanceCapacityTrendPoint,
} from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import { QueueJobsRunBy } from "../../../Types/InstanceCapacity/QueueWait";
import { JSONObject } from "../../../Types/JSON";
import { PostgresVolumeSource } from "../../../Types/InstallationHealth/PostgresDisk";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

const CHECKED_AT: string = "2026-12-03T10:15:00.000Z";
const MINUTE: number = 60 * 1000;
const GB: number = 1000 * 1000 * 1000;

// A server near three of its limits, and one it could not measure.
const busyFacts: () => InstanceCapacityFacts = (): InstanceCapacityFacts => {
  return {
    valkey: [
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: 2.9 * GB,
        maxBytes: 4 * GB,
      },
    ],
    queues: INSTANCE_CAPACITY_QUEUES.map((queue: string) => {
      return {
        queue,
        oldestWaitingMs: queue === "Telemetry" ? 14 * MINUTE : 0,
      };
    }),
    postgres: null,
    // A size the install does not tell, as on Docker Compose: no line (#12766).
    postgresDisk: { totalBytes: null, usedBytes: null },
    clickhouseDisks: [
      {
        host: "chi-oneuptime-0-0",
        diskName: "default",
        usedBytes: 81 * GB,
        totalBytes: 100 * GB,
      },
    ],
    clickhouseDiskSettings: { isNotificationOn: true, nearLimitPercent: 80 },
    probes: [
      { probeId: "probe-eu", probeName: "Probe EU", monitors: 100, late: 1 },
    ],
    hasGlobalProbes: true,
    isTelemetryWriterShedding: false,
    valkeyRefusePercent: 85,
  };
};

const answerOf: (facts: InstanceCapacityFacts) => JSONObject = (
  facts: InstanceCapacityFacts,
): JSONObject => {
  const answer: InstanceCapacityAnswer = {
    results: InstanceCapacityUtil.evaluate({ facts }),
    checkedAt: CHECKED_AT,
  };

  return JSON.parse(JSON.stringify(answer)) as JSONObject;
};

const respond: (data: JSONObject) => void = (data: JSONObject): void => {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

async function renderIn(
  locale: string,
  element: React.ReactElement = <CapacityChecks />,
): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

const row: (check: InstanceCapacityCheck) => HTMLElement = (
  check: InstanceCapacityCheck,
): HTMLElement => {
  return screen.getByTestId(`capacity-${check}`);
};

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the capacity checks", () => {
  test("ask the capacity route", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      new RegExp(`${INSTANCE_CAPACITY_API_ROUTE}$`),
    );
  });

  test("one line a limit: its name, its state, what was measured and where its limit is", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    expect(screen.getAllByRole("listitem")).toHaveLength(5);

    const valkey: HTMLElement = row(InstanceCapacityCheck.ValkeyMemory);

    expect(valkey).toHaveAttribute("data-state", "near-limit");
    expect(within(valkey).getByTestId("capacity-title")).toHaveTextContent(
      "Valkey memory",
    );
    expect(within(valkey).getByTestId("capacity-state")).toHaveTextContent(
      "Near the limit",
    );
    expect(
      withoutIsolateMarks(
        within(valkey).getByTestId("capacity-measure").textContent || "",
      ),
    ).toBe("Valkey uses 72.5% of its 4\u00A0GB memory limit.");
    expect(
      within(valkey)
        .getAllByTestId("capacity-limit")
        .map((limit: HTMLElement) => {
          return withoutIsolateMarks(limit.textContent || "");
        }),
    ).toEqual([
      "Near the limit from 70%, healthy again below 60%.",
      "Bulk telemetry is refused from 85%.",
      // Where OneUptime Health calls it something to fix (#12768).
      "Critical from 85%: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
    ]);

    const queues: HTMLElement = row(InstanceCapacityCheck.QueueBacklog);

    expect(queues).toHaveAttribute("data-state", "near-limit");
    expect(queues).toHaveTextContent(
      "The oldest job in the Telemetry queue has waited 14 minutes.",
    );

    const probes: HTMLElement = row(InstanceCapacityCheck.ProbeBacklog);

    expect(probes).toHaveAttribute("data-state", "healthy");
    expect(within(probes).getByTestId("capacity-state")).toHaveTextContent(
      "Healthy",
    );

    // ClickHouse's disk at 81% is near its limit (#12783).
    const clickhouse: HTMLElement = row(InstanceCapacityCheck.ClickhouseDisk);

    expect(clickhouse).toHaveAttribute("data-state", "near-limit");
    expect(within(clickhouse).getByTestId("capacity-title")).toHaveTextContent(
      "ClickHouse disk",
    );
    expect(
      withoutIsolateMarks(
        within(clickhouse).getByTestId("capacity-measure").textContent || "",
      ),
    ).toBe(
      "ClickHouse's disk default on chi-oneuptime-0-0 is 81% full: 81 GB of 100 GB used.",
    );
    expect(
      within(clickhouse)
        .getAllByTestId("capacity-limit")
        .map((limit: HTMLElement) => {
          return withoutIsolateMarks(limit.textContent || "");
        }),
    ).toEqual([
      "Near the limit from 80%, healthy again below 75%.",
      "Critical from 90%: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
      // And by when it fills (#12799): a page keeps a count with its word.
      "Near the limit too once it is forecast to fill within 14\u00A0days; within 3\u00A0days, master admins are emailed again.",
    ]);
  });

  test("each limit draws its last 30 days and says when it runs out (#12799)", async () => {
    const DAY: number = 24 * 60 * 60 * 1000;
    const checkedAt: number = Date.parse(CHECKED_AT);
    // ClickHouse's disk: 10 GB a day for four days, to 40 GB of 100 GB.
    const trend: Array<InstanceCapacityTrendPoint> = [4, 3, 2, 1, 0].map(
      (ago: number): InstanceCapacityTrendPoint => {
        return {
          time: checkedAt - ago * DAY,
          value: (40 - ago * 10) * GB,
          limit: 100 * GB,
        };
      },
    );
    const fullAt: string = new Date(checkedAt + 6 * DAY).toISOString();
    const answer: JSONObject = answerOf({
      ...busyFacts(),
      clickhouseDisks: [
        {
          host: "chi-oneuptime-0-0",
          diskName: "default",
          usedBytes: 40 * GB,
          totalBytes: 100 * GB,
          forecast: {
            state: "days",
            days: 6,
            perDay: 10 * GB,
            basis: InstanceCapacityForecastBasis.Partitions,
            fullAt,
          },
        },
      ],
    });

    for (const result of answer["results"] as Array<JSONObject>) {
      if (result["check"] === InstanceCapacityCheck.ClickhouseDisk) {
        result["trend"] = trend as unknown as Array<JSONObject>;
      }
    }

    respond(answer);
    await renderIn("en");

    const clickhouse: HTMLElement = row(InstanceCapacityCheck.ClickhouseDisk);

    // Near its limit at 40%: it fills within two weeks.
    expect(clickhouse).toHaveAttribute("data-state", "near-limit");
    expect(
      withoutIsolateMarks(
        within(clickhouse).getByTestId("capacity-forecast").textContent || "",
      ),
    ).toBe(
      `At 10\u00A0GB a day, it fills in about 6\u00A0days, around ${OneUptimeDate.getDateAsLocalDayMonthYearString(fullAt)}.`,
    );

    // One series, named by its row: its range in words, never its colour alone.
    const line: HTMLElement = within(clickhouse).getByRole("img");

    expect(withoutIsolateMarks(line.getAttribute("aria-label") || "")).toBe(
      "Last 30\u00A0days: from 0% to 40% of its limit.",
    );
    expect(
      within(clickhouse).getByTestId("capacity-trend-reading"),
    ).toHaveTextContent("Last 30 days");

    // The arrow keys read each point: the day before's 30 GB is 30%.
    fireEvent.keyDown(line, { key: "ArrowLeft" });

    expect(
      withoutIsolateMarks(
        within(clickhouse).getByTestId("capacity-trend-reading").textContent ||
          "",
      ),
    ).toBe(
      `30% on ${OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(new Date(checkedAt - DAY))}`,
    );

    // A limit with no samples yet and no forecast draws neither.
    const postgres: HTMLElement = row(
      InstanceCapacityCheck.PostgresConnections,
    );

    expect(within(postgres).queryByTestId("capacity-outlook")).toBeNull();
  });

  test("a limit too new to forecast says so, without a line", async () => {
    const answer: JSONObject = answerOf(busyFacts());
    const results: Array<InstanceCapacityResult> = (
      answer["results"] as unknown as Array<InstanceCapacityResult>
    ).map((result: InstanceCapacityResult): InstanceCapacityResult => {
      return result.check === InstanceCapacityCheck.ValkeyMemory
        ? {
            ...result,
            trend: [],
            forecast: {
              state: "not-enough-history",
              perDay: null,
              basis: null,
            },
          }
        : result;
    });

    respond({ ...answer, results: results as unknown as Array<JSONObject> });
    await renderIn("en");

    const valkey: HTMLElement = row(InstanceCapacityCheck.ValkeyMemory);

    expect(within(valkey).queryByTestId("capacity-trend")).toBeNull();
    expect(within(valkey).getByTestId("capacity-forecast")).toHaveTextContent(
      "There is not enough history yet to say when it reaches its limit.",
    );
  });

  test("a limit it could not measure says so, and never that it is healthy", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const postgres: HTMLElement = row(
      InstanceCapacityCheck.PostgresConnections,
    );

    expect(postgres).toHaveAttribute("data-state", "unknown");
    expect(within(postgres).getByTestId("capacity-state")).toHaveTextContent(
      "Unknown",
    );
    expect(within(postgres).getByTestId("capacity-measure")).toHaveTextContent(
      "This could not be measured just now.",
    );
    // Its setting is still there, for whoever plans ahead.
    expect(within(postgres).getByTestId("capacity-setting")).toHaveTextContent(
      "pgbouncer.enabled: true",
    );
  });

  test("each line names the setting that gives it more room, as it is typed", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const settings: (check: InstanceCapacityCheck) => Array<string> = (
      check: InstanceCapacityCheck,
    ): Array<string> => {
      return Array.from(
        within(row(check))
          .getByTestId("capacity-setting")
          .querySelectorAll("code"),
      ).map((code: Element) => {
        return code.textContent || "";
      });
    };

    expect(settings(InstanceCapacityCheck.ValkeyMemory)).toEqual([
      "valkey.master.resources.limits.memory",
      "valkey.maxmemory",
      "VALKEY_MAX_MEMORY",
      "maxmemory",
    ]);
    expect(settings(InstanceCapacityCheck.QueueBacklog)).toEqual([
      "WORKER_REPLICAS",
      "worker.keda.maxReplicas",
      "worker.replicaCount",
    ]);
    expect(settings(InstanceCapacityCheck.PostgresConnections)).toEqual([
      "POSTGRES_MAX_CONNECTIONS",
      "pgbouncer.enabled: true",
      "deployment.databaseMaxOpenConnections",
      "max_connections",
    ]);
    /*
     * A server that cannot tell how it was installed says both ways for
     * ClickHouse's disk too (#12783): the Helm value that sizes its volume,
     * and the server's own disk on Docker Compose. Each install's own words
     * are the next test's.
     */
    expect(settings(InstanceCapacityCheck.ClickhouseDisk)).toEqual([
      "clickhouse.persistence.size",
      "helm upgrade",
    ]);
    expect(settings(InstanceCapacityCheck.ProbeBacklog)).toEqual([
      "replicaCount",
      "monitoringWorkers",
      "monitorFetchLimit",
      "GLOBAL_PROBE_1_MONITORING_WORKERS",
      "GLOBAL_PROBE_1_NAME",
      "GLOBAL_PROBE_2_MONITORING_WORKERS",
      "GLOBAL_PROBE_2_NAME",
    ]);
    expect(
      withoutIsolateMarks(
        within(row(InstanceCapacityCheck.ValkeyMemory)).getByTestId(
          "capacity-setting",
        ).textContent || "",
      ),
    ).toBe(
      "Give Valkey more memory: raise valkey.master.resources.limits.memory, of which Valkey uses 75% (60% with persistence), or set valkey.maxmemory. On Docker Compose, raise VALKEY_MAX_MEMORY. On an external Valkey, raise its maxmemory.",
    );
  });

  test("when the install cannot be told, workers, telemetry writers and PgBouncer name both Docker Compose and Kubernetes (#13030)", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.App,
      }),
    );

    await renderIn("en");

    const queueText: string = withoutIsolateMarks(
      within(row(InstanceCapacityCheck.QueueBacklog)).getByTestId(
        "capacity-setting",
      ).textContent || "",
    );

    expect(queueText).toContain("Docker Compose");
    expect(queueText).toContain("COMPOSE_PROFILES=worker");
    expect(queueText).toContain("Kubernetes");
    expect(queueText).toContain("app.replicaCount");
    expect(queueText).not.toContain("worker.replicaCount");

    const postgresText: string = withoutIsolateMarks(
      within(row(InstanceCapacityCheck.PostgresConnections)).getByTestId(
        "capacity-setting",
      ).textContent || "",
    );

    expect(postgresText).toContain("Docker Compose");
    expect(postgresText).toContain("POSTGRES_MAX_CONNECTIONS");
    expect(postgresText).toContain("Kubernetes");
    expect(postgresText).toContain("pgbouncer.enabled: true");

    cleanup();
    respond(
      answerOf({
        ...busyFacts(),
        installKind: ServerInstallKind.Unknown,
        isTelemetryWriterShedding: true,
      }),
    );

    await renderIn("en");

    const writerText: string = withoutIsolateMarks(
      within(row(InstanceCapacityCheck.QueueBacklog)).getByTestId(
        "capacity-setting",
      ).textContent || "",
    );

    expect(writerText).toContain("TELEMETRY_WRITER_REPLICAS");
    expect(writerText).toContain("telemetryWriter.replicaCount");
  });

  test("ClickHouse's disk names the way to give it room for how the server was installed (#12783)", async () => {
    const settingsOn: (
      installKind: ServerInstallKind,
    ) => Promise<Array<string>> = async (
      installKind: ServerInstallKind,
    ): Promise<Array<string>> => {
      cleanup();
      respond(answerOf({ ...busyFacts(), installKind: installKind }));

      await renderIn("en");

      return Array.from(
        within(row(InstanceCapacityCheck.ClickhouseDisk))
          .getByTestId("capacity-setting")
          .querySelectorAll("code"),
      ).map((code: Element) => {
        return code.textContent || "";
      });
    };

    // On Kubernetes, the Helm values that size ClickHouse's volume.
    expect(await settingsOn(ServerInstallKind.Kubernetes)).toEqual([
      "clickhouse.persistence.size",
      "clickhouseOperator.altinity.persistence.size",
      "helm upgrade",
    ]);
    // On Docker Compose, the volume on the server's own disk: never a Helm value.
    expect(await settingsOn(ServerInstallKind.DockerCompose)).toEqual([
      "clickhouse",
    ]);
  });

  test("on the standalone quickstart, each setting is the .env beside compose.quickstart.yml's, never config.env, npm or a Helm value (#13405)", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        installKind: ServerInstallKind.DockerComposeQuickstart,
      }),
    );

    await renderIn("en");

    const settings: Array<string> = screen
      .getAllByTestId("capacity-setting")
      .map((setting: HTMLElement): string => {
        return withoutIsolateMarks(setting.textContent || "");
      });

    expect(settings.length).toBeGreaterThan(0);

    for (const setting of settings) {
      expect(setting).not.toMatch(/config\.env|\bnpm\b|Helm|helm|kubectl/);
    }

    expect(
      withoutIsolateMarks(
        within(row(InstanceCapacityCheck.ValkeyMemory)).getByTestId(
          "capacity-setting",
        ).textContent || "",
      ),
    ).toBe(
      "Give Valkey more memory: raise VALKEY_MAX_MEMORY in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. On an external Valkey, raise its maxmemory.",
    );
  });

  test("PostgreSQL's disk has a line where the install tells the size of its volume, and none where it does not (#12766)", async () => {
    respond(answerOf(busyFacts()));
    await renderIn("en");

    expect(
      screen.queryByTestId(`capacity-${InstanceCapacityCheck.PostgresDisk}`),
    ).toBeNull();

    cleanup();
    respond(
      answerOf({
        ...busyFacts(),
        postgresDisk: {
          totalBytes: 100 * GB,
          usedBytes: 84 * GB,
          source: PostgresVolumeSource.Chart,
        },
      }),
    );
    await renderIn("en");

    const disk: HTMLElement = row(InstanceCapacityCheck.PostgresDisk);

    expect(disk).toHaveAttribute("data-state", "near-limit");
    expect(within(disk).getByTestId("capacity-title")).toHaveTextContent(
      "PostgreSQL disk",
    );
    expect(
      withoutIsolateMarks(
        within(disk).getByTestId("capacity-measure").textContent || "",
      ),
    ).toBe(
      "PostgreSQL's volume is 84% full: 84 GB of 100 GB used, by its databases and WAL.",
    );
    expect(
      within(disk)
        .getAllByTestId("capacity-limit")
        .map((limit: HTMLElement) => {
          return withoutIsolateMarks(limit.textContent || "");
        }),
    ).toEqual([
      "Near the limit from 80%, healthy again below 75%.",
      "Critical from 90%: master admins are emailed again.",
    ]);
    expect(
      Array.from(
        within(disk).getByTestId("capacity-setting").querySelectorAll("code"),
      ).map((code: Element) => {
        return code.textContent || "";
      }),
    ).toEqual(["postgresql.primary.persistence.size", "helm upgrade"]);
  });

  test("Valkey has a line where OneUptime runs with one, and none where it runs without (#17055)", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        valkey: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 3.6 * GB,
            maxBytes: 4 * GB,
          },
        ],
      }),
    );
    await renderIn("en");

    expect(row(InstanceCapacityCheck.ValkeyMemory)).toHaveAttribute(
      "data-state",
      "near-limit",
    );

    cleanup();
    // As the server answers it without a Valkey.
    const answer: JSONObject = answerOf({ ...busyFacts(), valkey: [] });

    (answer["results"] as Array<JSONObject>)[0]!["isNotApplicable"] = true;
    respond(answer);
    await renderIn("en");

    expect(
      screen.queryByTestId(`capacity-${InstanceCapacityCheck.ValkeyMemory}`),
    ).toBeNull();
    expect(
      screen.getByTestId(`capacity-${InstanceCapacityCheck.QueueBacklog}`),
    ).toBeInTheDocument();
  });

  test("says when it was checked, and Re-check reads it again in place", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    expect(screen.getByTestId("capacity-checked-at")).toHaveTextContent(
      /^Checked /,
    );

    const healthy: InstanceCapacityFacts = {
      ...busyFacts(),
      valkey: [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: GB,
          maxBytes: 4 * GB,
        },
      ],
    };

    respond(answerOf(healthy));

    await act(async () => {
      screen.getByRole("button", { name: CAPACITY_COPY.recheck }).click();
    });
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(row(InstanceCapacityCheck.ValkeyMemory)).toHaveAttribute(
      "data-state",
      "healthy",
    );
  });

  test("draws a skeleton while it reads, with Re-check disabled", async () => {
    let resolveLoad!: (value: unknown) => void;

    mockGet.mockImplementationOnce((): Promise<unknown> => {
      return new Promise<unknown>((resolve: (value: unknown) => void) => {
        resolveLoad = resolve;
      });
    });

    await renderIn("en");

    expect(screen.getByTestId("capacity-skeleton")).toBeVisible();
    expect(
      screen.getByRole("button", { name: CAPACITY_COPY.recheck }),
    ).toBeDisabled();

    resolveLoad(new HTTPResponse<JSONObject>(200, answerOf(busyFacts()), {}));
    await flush();

    expect(screen.queryByTestId("capacity-skeleton")).toBeNull();
    expect(screen.getAllByRole("listitem")).toHaveLength(5);
  });

  test("a read that fails says what failed, and Try again reads it again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        422,
        { message: "Only master admins can see this." },
        {},
      ),
    );

    await renderIn("en");

    expect(screen.getByTestId("capacity")).toHaveTextContent(
      "Only master admins can see this.",
    );

    respond(answerOf(busyFacts()));

    await act(async () => {
      screen.getByTestId("refresh-button").click();
    });
    await flush();

    expect(screen.getAllByRole("listitem")).toHaveLength(5);
  });

  test("an answer that is not one says so too", async () => {
    respond({ html: "<p>proxy error</p>" });

    await renderIn("en");

    expect(screen.getByTestId("capacity")).toHaveTextContent(
      CAPACITY_COPY.loadFailed,
    );
  });
});

describe("the page", () => {
  test("is OneUptime Health > Capacity, and the Health menu opens it", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en", <HealthCapacity />);

    expect(screen.getByTestId("capacity")).toBeVisible();
    expect((RouteMap[PageMap.HEALTH_CAPACITY] as Route).toString()).toBe(
      "/admin/health/capacity",
    );

    cleanup();
    await renderIn("en", <HealthSideMenu />);

    expect(screen.getByText("Capacity").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/capacity",
    );
  });
});

/*
 * Every word the page can show: its own, each check's name and state, what
 * it measured, where its limit is and its setting.
 */
const PAGE_WORDS: Array<string> = [
  "Capacity",
  CAPACITY_COPY.title,
  CAPACITY_COPY.description,
  CAPACITY_COPY.loadFailed,
  CAPACITY_COPY.recheck,
  CAPACITY_COPY.checkedAt,
  ...Object.values(INSTANCE_CAPACITY_TITLES),
  ...Object.values(INSTANCE_CAPACITY_STATES),
  ...Object.values(INSTANCE_CAPACITY_MEASURES),
  ...Object.values(INSTANCE_CAPACITY_LIMITS),
  // When each limit runs out, and its last 30 days (#12799).
  ...Object.values(INSTANCE_CAPACITY_FORECASTS),
  CAPACITY_TREND_COPY.lastDays.other,
  CAPACITY_TREND_COPY.rangeOfLimit,
  CAPACITY_TREND_COPY.range,
  CAPACITY_TREND_COPY.point,
  ...Object.values(INSTANCE_CAPACITY_SETTINGS).map(
    (setting: { template: string }): string => {
      return setting.template;
    },
  ),
  ...Object.values(INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH).map(
    (setting: { template: string }): string => {
      return setting.template;
    },
  ),
  // The instance log names each check's notifications.
  "Valkey Memory Capacity Notification",
  "Background Jobs Capacity Notification",
  "PostgreSQL Connections Capacity Notification",
  "PostgreSQL Disk Capacity Notification",
  "Global Probes Capacity Notification",
];

describe("in every language the Admin Dashboard speaks", () => {
  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders, in its own language",
    (language: string) => {
      const locale: Locale = readLocale(language);
      const english: Locale = readLocale("en");

      for (const words of PAGE_WORDS) {
        expect({ words, english: english[words] }).toEqual({
          words,
          english: words,
        });
        expect({ language, words, has: typeof locale[words] }).toEqual({
          language,
          words,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[words])).sort()).toEqual(
          getTemplatePlaceholders(words).sort(),
        );

        // Every word but a product's name is the language's own.
        if (words !== "Valkey") {
          expect({ language, words, same: locale[words] === words }).toEqual({
            language,
            words,
            same: false,
          });
        }
      }
    },
  );

  test.each(["de", "fa", "ja"])(
    "the page reads in %s",
    async (language: string) => {
      respond(answerOf(busyFacts()));

      await renderIn(language);

      const locale: Locale = readLocale(language);
      const text: string = withoutIsolateMarks(
        screen.getByTestId("capacity").textContent || "",
      );

      expect(text).toContain(
        String(
          locale[INSTANCE_CAPACITY_STATES[InstanceCapacityState.NearLimit]],
        ),
      );
      expect(text).toContain(
        String(
          locale[INSTANCE_CAPACITY_TITLES[InstanceCapacityCheck.QueueBacklog]],
        ),
      );
      expect(text).toContain(
        String(locale[INSTANCE_CAPACITY_MEASURES.unknown]),
      );
      expect(text).not.toContain("could not be measured");
      expect(text).not.toContain("Give Valkey more memory");
      // The setting's names are drawn as typed, in every language.
      expect(text).toContain("valkey.master.resources.limits.memory");
    },
  );

  test("Persian writes the figures in its own digits", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("fa");

    const measure: string = withoutIsolateMarks(
      within(row(InstanceCapacityCheck.ValkeyMemory)).getByTestId(
        "capacity-measure",
      ).textContent || "",
    );

    expect(measure).toContain("۷۲٫۵");
    expect(measure).not.toMatch(/[0-9]/);
  });
});
