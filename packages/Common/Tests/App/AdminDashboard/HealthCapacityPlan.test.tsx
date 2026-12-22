import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > CAPACITY > PLAN (#12915): under Limits, the scale
 * profile that fits what this server measured, the change that gets it
 * there - a helm upgrade, or config.env lines and npm start - ready to
 * copy, how each resource fits, and what was measured over which days,
 * read from GET /admin/health/capacity/plan. A read that fails says so
 * rather than drawing nothing.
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
  INSTANCE_CAPACITY_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Capacity";
import CapacityPlanCard, {
  CAPACITY_PLAN_API_ROUTE,
  CAPACITY_PLAN_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/CapacityPlan";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import CapacityPlanUtil, {
  CAPACITY_PLAN_CHANGE_WORDS,
  CapacityPlan,
  CapacityPlanFacts,
  CapacityPlanInstall,
  CapacityPlanTelemetryFacts,
  getCapacityPlanWindow,
  toCapacityPlanDay,
} from "../../../Types/Capacity/CapacityPlan";
import {
  CLICKHOUSE_VOLUME_SETTING,
  STOCK_COMPOSE_INSTALL,
} from "../../../Types/Capacity/CapacityPlanChange";
import { DAY_IN_MS } from "../../../Types/Capacity/GrowthForecast";
import { ScaleProfileName } from "../../../Types/Capacity/ScaleProfiles";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { JSONObject } from "../../../Types/JSON";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

async function englishInstance(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ) as Record<string, unknown>,
      },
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

async function renderCard(
  element: React.ReactElement = <CapacityPlanCard />,
): Promise<void> {
  const instance: i18n = await englishInstance();

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

const GB: number = 1000 * 1000 * 1000;
const NOW: Date = new Date(Date.UTC(2026, 11, 6, 9, 30, 0));
const CHECKED_AT: string = "2026-12-06T09:30:00.000Z";

// 30 complete days of `perDay` GB, each kept 15 days.
const telemetryAt: (perDay: number) => CapacityPlanTelemetryFacts = (
  perDay: number,
): CapacityPlanTelemetryFacts => {
  const end: Date = getCapacityPlanWindow(NOW).end;
  const dailyGb: Array<{ day: string; gb: number }> = [];

  for (let index: number = 30; index >= 1; index--) {
    dailyGb.push({
      day: toCapacityPlanDay(new Date(end.getTime() - index * DAY_IN_MS)),
      gb: perDay,
    });
  }

  return {
    startDay: dailyGb[0]!.day,
    endDay: dailyGb[dailyGb.length - 1]!.day,
    days: 30,
    dailyGb: dailyGb,
    gbDaysOnDisk: perDay * 30 * 16,
  };
};

// The capacity checks with every limit far from its own.
const limits: () => CapacityPlanFacts["limits"] =
  (): CapacityPlanFacts["limits"] => {
    return InstanceCapacityUtil.evaluate({
      facts: {
        valkey: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: GB,
            maxBytes: 4 * GB,
          },
        ],
        queues: INSTANCE_CAPACITY_QUEUES.map((queue: string) => {
          return { queue, oldestWaitingMs: 0 };
        }),
        postgres: { inUse: 20, max: 100 },
        clickhouseDisks: [
          {
            host: "clickhouse-0",
            diskName: "default",
            usedBytes: 20 * GB,
            totalBytes: 100 * GB,
          },
        ],
        probes: [
          { probeId: "probe-1", probeName: "Probe EU", monitors: 100, late: 0 },
        ],
        hasGlobalProbes: true,
        isTelemetryWriterShedding: false,
        valkeyRefusePercent: 85,
      },
    });
  };

// A small Helm release, its ClickHouse on the profile's 50Gi.
const HELM_SMALL: CapacityPlanInstall = {
  kind: ServerInstallKind.Kubernetes,
  helm: {
    scale: "small",
    profile: ScaleProfileName.Small,
    release: "oneuptime",
    namespace: "oneuptime",
    chartVersion: "9.1.0",
    clickhouseVolumeSetting: CLICKHOUSE_VOLUME_SETTING,
    clickhouseVolumeSize: "50Gi",
    clickhouseShards: 1,
  },
  compose: null,
};

const COMPOSE_STOCK: CapacityPlanInstall = {
  kind: ServerInstallKind.DockerCompose,
  helm: null,
  compose: STOCK_COMPOSE_INSTALL,
};

// The plan the API answers for 20 GB of telemetry a day on `install`.
const planFor: (install: CapacityPlanInstall) => JSONObject = (
  install: CapacityPlanInstall,
): JSONObject => {
  const plan: CapacityPlan = {
    ...CapacityPlanUtil.plan({
      now: NOW,
      telemetry: telemetryAt(20),
      clickhouseDisks: null,
      limits: limits(),
      monitors: 120,
      probes: { total: 2, connected: 2 },
      install: install,
    }),
    checkedAt: CHECKED_AT,
  };

  return JSON.parse(JSON.stringify(plan)) as JSONObject;
};

const respond: (data: JSONObject) => void = (data: JSONObject): void => {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

const changes: () => Array<HTMLElement> = (): Array<HTMLElement> => {
  return screen.queryAllByTestId("capacity-plan-change");
};

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the capacity plan", () => {
  test("asks the plan route", async () => {
    respond(planFor(HELM_SMALL));

    await renderCard();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      new RegExp(`${CAPACITY_PLAN_API_ROUTE}$`),
    );
  });

  test("names the profile to move to, and prints the helm upgrade that gets there", async () => {
    respond(planFor(HELM_SMALL));

    await renderCard();

    const next: HTMLElement = screen.getByTestId("capacity-plan-next");

    expect(next).toHaveAttribute("data-profile", "medium");
    expect(next).toHaveTextContent(
      "Move to medium: it is the starting tier for up to 30 GB of telemetry a day, and this server took 20 GB.",
    );
    expect(changes()).toHaveLength(1);
    expect(changes()[0]).toHaveTextContent(
      CAPACITY_PLAN_CHANGE_WORDS.helmUpgrade,
    );
    expect(changes()[0]!.textContent).toContain(
      "helm upgrade oneuptime oneuptime/oneuptime --namespace oneuptime --version 9.1.0",
    );
    expect(changes()[0]!.textContent).toContain("--set scale=medium");
    expect(changes()[0]!.textContent).toContain(
      "--set clickhouse.persistence.size=170Gi",
    );
  });

  test("says how each resource fits, and what it measured over which days", async () => {
    respond(planFor(HELM_SMALL));

    await renderCard();

    const disk: HTMLElement = screen.getByTestId(
      `capacity-plan-fit-${InstanceCapacityCheck.ClickhouseDisk}`,
    );

    expect(screen.getByTestId("capacity-plan-fit-telemetry")).toHaveAttribute(
      "data-fit",
      "over",
    );
    expect(disk).toHaveAttribute("data-fit", "over");
    expect(within(disk).getByText("Over")).toBeVisible();
    expect(disk).toHaveTextContent("The disk is too small");
    expect(
      screen.getByTestId(
        `capacity-plan-fit-${InstanceCapacityCheck.PostgresConnections}`,
      ),
    ).toHaveAttribute("data-fit", "ok");

    const measured: HTMLElement = screen.getByTestId("capacity-plan-measured");

    expect(measured).toHaveTextContent(CAPACITY_PLAN_COPY.measuredTitle);
    expect(measured).toHaveTextContent(
      "over the 30 days from Nov 6, 2026 to Dec 5, 2026",
    );
    expect(measured).toHaveTextContent(
      "Installed with the Helm chart, at scale: small.",
    );
    expect(screen.getByTestId("capacity-plan")).toHaveTextContent(/Checked /);
  });

  test("on Docker Compose, prints the config.env lines, then npm start", async () => {
    respond(planFor(COMPOSE_STOCK));

    await renderCard();

    expect(screen.getByTestId("capacity-plan-next")).toHaveAttribute(
      "data-profile",
      "medium",
    );

    const change: HTMLElement = changes()[0]!;

    expect(change).toHaveTextContent(CAPACITY_PLAN_CHANGE_WORDS.configEnv);
    expect(change.textContent).toContain(
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
    );
    expect(change.textContent).toContain(
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
    );
    expect(change).toHaveTextContent(CAPACITY_PLAN_CHANGE_WORDS.then);
    expect(change.textContent).toContain("npm start");
  });

  test("a read that fails says what failed, and Try again reads it again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        422,
        { message: "Only master admins can see this." },
        {},
      ),
    );

    await renderCard();

    expect(screen.getByTestId("capacity-plan")).toHaveTextContent(
      "Only master admins can see this.",
    );

    respond(planFor(HELM_SMALL));

    await act(async () => {
      screen.getByTestId("refresh-button").click();
    });
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("capacity-plan-next")).toBeVisible();
  });

  test("an answer that is not a plan says so too", async () => {
    respond({ html: "<p>proxy error</p>" });

    await renderCard();

    expect(screen.getByTestId("capacity-plan")).toHaveTextContent(
      CAPACITY_PLAN_COPY.loadFailed,
    );
  });
});

describe("the Capacity page", () => {
  test("draws the plan under Limits", async () => {
    const answer: InstanceCapacityAnswer = {
      results: limits(),
      checkedAt: CHECKED_AT,
    };

    mockGet.mockImplementation((request: unknown): Promise<unknown> => {
      const url: string = (request as { url: URL }).url.toString();

      return Promise.resolve(
        new HTTPResponse<JSONObject>(
          200,
          url.endsWith(CAPACITY_PLAN_API_ROUTE)
            ? planFor(HELM_SMALL)
            : url.endsWith(INSTANCE_CAPACITY_API_ROUTE)
              ? (JSON.parse(JSON.stringify(answer)) as JSONObject)
              : {},
          {},
        ),
      );
    });

    await renderCard(<HealthCapacity />);

    const limitsCard: HTMLElement = screen.getByTestId("capacity");
    const planCard: HTMLElement = screen.getByTestId("capacity-plan");

    expect(within(limitsCard).getAllByRole("listitem").length).toBeGreaterThan(
      0,
    );
    expect(screen.getByTestId("capacity-plan-next")).toBeVisible();
    expect(
      limitsCard.compareDocumentPosition(planCard) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});
