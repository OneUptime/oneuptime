import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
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
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Probe replicas, on the Global Probes page of every edition (#12791).
 *
 * A probe's findings name its copies by hostname. The card lists each
 * copy of each connected probe (GET /admin/health/probe-replicas): its
 * hostname, the version it runs, when it last reported, and what is wrong
 * with it, in words. It says so when PostgreSQL or Valkey does not answer,
 * when no probe is connected, and when the answer could not be read.
 *
 * The admin API is a stand-in; the English locale is the real one.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      // The message the error states, as the real one reads it.
      getFriendlyMessage: (err: unknown): string => {
        const message: unknown = (err as { message?: unknown } | null)?.message;

        return typeof message === "string" ? message : String(err);
      },
    },
  };
});

import ProbeReplicas, {
  PROBE_REPLICAS_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ProbeReplicas";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { JSONObject } from "../../../Types/JSON";

const EN_LOCALE: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
);

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(fs.readFileSync(EN_LOCALE, "utf8")) as Record<
          string,
          unknown
        >,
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

const answer: (data: JSONObject) => HTTPResponse<JSONObject> = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

const FLEET: JSONObject = {
  checked: true,
  probes: [
    {
      probeId: "p-1",
      probeName: "US-East",
      replicas: [
        {
          instanceId: "a",
          hostname: "probe-one-aaaa",
          version: "18.4.0",
          reportedAt: "2026-12-04T10:00:00.000Z",
          issues: [],
        },
        {
          instanceId: "b",
          hostname: "probe-one-bbbb",
          version: null,
          reportedAt: "2026-12-04T10:00:00.000Z",
          issues: ["batcher_drops", "high_event_loop_drift"],
        },
      ],
    },
    { probeId: "p-2", probeName: "US-West", replicas: [] },
  ],
};

async function renderCard(): Promise<void> {
  const instance: i18n = await english();

  render(
    <I18nextProvider i18n={instance}>
      <ProbeReplicas />
    </I18nextProvider>,
  );

  await flush();
}

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Probe replicas", () => {
  test("asks the probe replicas route, and draws the card's lines while it waits", async () => {
    mockGet.mockReturnValue(new Promise<never>((): void => {}));

    const instance: i18n = await english();

    render(
      <I18nextProvider i18n={instance}>
        <ProbeReplicas />
      </I18nextProvider>,
    );

    expect(screen.getByText("Probe replicas")).toBeInTheDocument();
    expect(screen.getByTestId("probe-replicas-skeleton")).toBeInTheDocument();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      PROBE_REPLICAS_API_ROUTE,
    );
  });

  test("lists each copy of each probe with its hostname, version, last report and what is wrong with it", async () => {
    mockGet.mockResolvedValue(answer(FLEET));

    await renderCard();

    const probes: Array<HTMLElement> = screen.getAllByTestId(
      "probe-replicas-probe",
    );

    expect(probes).toHaveLength(2);
    expect(probes[0]).toHaveTextContent("US-East");

    const copies: Array<HTMLElement> = within(
      probes[0] as HTMLElement,
    ).getAllByTestId("probe-replica");

    expect(copies).toHaveLength(2);

    const healthy: HTMLElement = copies[0] as HTMLElement;

    expect(healthy).toHaveTextContent("probe-one-aaaa");
    expect(healthy).toHaveTextContent("Version 18.4.0");
    expect(healthy).toHaveTextContent(/Last report .+/);
    expect(
      within(healthy).getByTestId("probe-replica-issues"),
    ).toHaveTextContent("Nothing wrong");

    const troubled: HTMLElement = copies[1] as HTMLElement;
    const issues: HTMLElement = within(troubled).getByTestId(
      "probe-replica-issues",
    );

    expect(troubled).toHaveTextContent("probe-one-bbbb");
    expect(issues).toHaveTextContent("Dropped results");
    expect(issues).toHaveTextContent("Short of CPU");
    expect(issues).not.toHaveTextContent("Nothing wrong");
    // A version it did not report is the empty mark, not "Version".
    expect(
      within(troubled).getByTestId("probe-replica-version"),
    ).not.toHaveTextContent("Version");

    // A connected probe none of whose copies reported says so.
    expect(probes[1]).toHaveTextContent("US-West");
    expect(probes[1]).toHaveTextContent(
      "No copy of it reported in the last 5 minutes.",
    );
  });

  test("says when no probe is connected", async () => {
    mockGet.mockResolvedValue(answer({ checked: true, probes: [] }));

    await renderCard();

    expect(screen.getByTestId("probe-replicas-none")).toHaveTextContent(
      "No probe is connected.",
    );
  });

  test("says when PostgreSQL or Valkey does not answer", async () => {
    mockGet.mockResolvedValue(answer({ checked: false, probes: [] }));

    await renderCard();

    expect(screen.getByTestId("probe-replicas-not-checked")).toHaveTextContent(
      "PostgreSQL or Valkey does not answer, so the probes' copies could not be read.",
    );
  });

  test("an error says why, and Refresh reads them again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        { error: "The server did not answer in 30 seconds." },
        {},
      ),
    );
    mockGet.mockResolvedValueOnce(answer(FLEET));

    await renderCard();

    expect(
      screen.getByText("The server did not answer in 30 seconds.", {
        exact: false,
      }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("refresh-button"));
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getAllByTestId("probe-replica")).toHaveLength(2);
  });

  test("links the probe replica health guide", async () => {
    mockGet.mockResolvedValue(answer(FLEET));

    await renderCard();

    expect(screen.getByText("Read the guide").closest("a")).toHaveAttribute(
      "href",
      expect.stringContaining(ONEUPTIME_HEALTH_GUIDES.probeReplicaHealth),
    );
  });
});
