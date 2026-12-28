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
 * ONEUPTIME HEALTH > CAPACITY > PLAN (#12915, #13095): under Limits, whether
 * the scale profile that runs still fits what this server measured, the change
 * to make - a helm upgrade, or config.env lines and npm start - ready to copy,
 * how each resource fits, and what was measured over which days, as GET
 * /admin/health/capacity/plan answers (Helpers/CapacityPlans). A read that
 * fails says so rather than drawing nothing.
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
import { CAPACITY_PLAN_CHANGE_WORDS } from "../../../Types/Capacity/CapacityPlan";
import {
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityResult,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import { getCapacityPlanOf } from "../../Helpers/CapacityPlans";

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

const nextOf: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId("capacity-plan-next");
};

const fitOf: (resource: string) => HTMLElement = (
  resource: string,
): HTMLElement => {
  return screen.getByTestId(`capacity-plan-fit-${resource}`);
};

describe("the capacity plan", () => {
  test("asks the plan route", async () => {
    respond(getCapacityPlanOf("fits"));

    await renderCard();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      new RegExp(`${CAPACITY_PLAN_API_ROUTE}$`),
    );
  });

  test("of a server short of connections names the profile to move to, and prints the helm upgrade that gets there", async () => {
    respond(getCapacityPlanOf("short-of-connections"));

    await renderCard();

    expect(nextOf()).toHaveAttribute("data-profile", "medium");
    expect(nextOf()).toHaveTextContent(
      "Move to medium: the resources below that are tight or over need the room it gives.",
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
    respond(getCapacityPlanOf("short-of-connections"));

    await renderCard();

    const disk: HTMLElement = fitOf(InstanceCapacityCheck.ClickhouseDisk);
    const connections: HTMLElement = fitOf(
      InstanceCapacityCheck.PostgresConnections,
    );

    expect(fitOf("telemetry")).toHaveAttribute("data-fit", "tight");
    expect(within(fitOf("telemetry")).getByText("Tight")).toBeVisible();
    expect(disk).toHaveAttribute("data-fit", "over");
    expect(within(disk).getByText("Over")).toBeVisible();
    expect(disk).toHaveTextContent("The disk is too small");
    expect(connections).toHaveAttribute("data-fit", "over");
    expect(connections).toHaveTextContent("95 of 100");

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

  // #13095: the starting tiers say where to start, not what a profile takes.
  test("of a server that takes more than its tier, with nothing short, says that nothing is to change", async () => {
    respond(getCapacityPlanOf("past-its-tier"));

    await renderCard();

    expect(nextOf()).toHaveAttribute("data-profile", "small");
    expect(nextOf()).toHaveTextContent(
      "small fits what this server measured: nothing to change.",
    );
    expect(changes()).toEqual([]);
    expect(fitOf("telemetry")).toHaveAttribute("data-fit", "tight");
    expect(fitOf("telemetry")).toHaveTextContent(
      "small is the starting tier for up to 7 GB. Nothing measured on this server is short, so it need not move yet.",
    );
  });

  test("of a server that refuses telemetry moves it up, and says that it does", async () => {
    respond(getCapacityPlanOf("telemetry-refused"));

    await renderCard();

    expect(nextOf()).toHaveAttribute("data-profile", "medium");
    expect(changes()[0]!.textContent).toContain("--set scale=medium");
    expect(fitOf("telemetry")).toHaveAttribute("data-fit", "over");
    expect(fitOf("telemetry")).toHaveTextContent(
      "OneUptime refuses telemetry now: it comes in faster than ClickHouse stores it.",
    );
  });

  test("on Docker Compose, prints the config.env lines, then npm start", async () => {
    respond(getCapacityPlanOf("compose-short"));

    await renderCard();

    expect(nextOf()).toHaveAttribute("data-profile", "medium");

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

    respond(getCapacityPlanOf("fits"));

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
    const plan: JSONObject = getCapacityPlanOf("fits");
    const answer: InstanceCapacityAnswer = {
      results: (plan["fits"] as JSONArray)
        .map((row: JSONObject): unknown => {
          return row["limit"];
        })
        .filter(Boolean) as Array<InstanceCapacityResult>,
      checkedAt: plan["checkedAt"] as string,
    };

    mockGet.mockImplementation((request: unknown): Promise<unknown> => {
      const url: string = (request as { url: URL }).url.toString();

      return Promise.resolve(
        new HTTPResponse<JSONObject>(
          200,
          url.endsWith(CAPACITY_PLAN_API_ROUTE)
            ? plan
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
