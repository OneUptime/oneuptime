import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > SUPPORT BUNDLE (#12796).
 *
 * Its Running Processes card lists every OneUptime process that runs -
 * each with its role, its host and its release - and Valkey's release, and
 * says first when they do not all run one release. Its support bundle card
 * lists every section the bundle holds before it is downloaded, the
 * visitor addresses by name.
 *
 * The admin API is a stand-in; the locale files are the real ones.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        const message: unknown = (err as { message?: unknown } | null)?.message;

        return typeof message === "string" ? message : "Something went wrong";
      },
    },
  };
});

import RunningProcesses, {
  FLEET_PROCESSES_API_ROUTE,
  describeFleetVersions,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/RunningProcesses";
import SupportBundle from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SupportBundle";
import { SUPPORT_BUNDLE_CONTENTS } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SupportBundleContents";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const PROCESSES: JSONObject = {
  source: "fleet",
  unavailableReason: null,
  processes: [
    {
      role: "app",
      hostname: "oneuptime-app-6f7-q2",
      version: "10.0.1",
      gitSha: "a1b2c3d",
      startedAt: "2026-12-04T08:00:00.000Z",
      lastSeenAt: "2026-12-04T12:00:00.000Z",
    },
    {
      role: "worker",
      hostname: "oneuptime-worker-7d9f8-abcde",
      version: "9.9.0",
      gitSha: null,
      startedAt: null,
      lastSeenAt: "2026-12-04T11:59:30.000Z",
    },
    {
      role: "probe",
      hostname: "oneuptime-probe-1-6c9d",
      version: "10.0.1",
      gitSha: null,
      startedAt: "2026-12-04T09:00:00.000Z",
      lastSeenAt: "2026-12-04T11:59:45.000Z",
    },
  ],
  stoppedReporting: [
    {
      role: "telemetry-writer",
      hostname: "oneuptime-telemetry-writer-0",
      version: "10.0.1",
      gitSha: null,
      startedAt: null,
      lastSeenAt: "2026-12-04T10:00:00.000Z",
    },
  ],
  versions: [
    { version: "10.0.1", processes: 2 },
    { version: "9.9.0", processes: 1 },
  ],
  isMixedVersions: true,
  isTruncated: false,
  reportEverySeconds: 60,
  staleAfterSeconds: 180,
  valkey: { engine: "valkey", version: "8.1.10" },
};

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderInEnglish(element: ReactElement): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    resources: { en: { translation: readLocale("en") } },
    interpolation: { escapeValue: false },
  });

  render(<I18nextProvider i18n={instance}>{element}</I18nextProvider>);

  await flush();
}

function textOf(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "")
    .replace(/\s+/g, " ")
    .trim();
}

beforeEach(() => {
  mockGet.mockReset();
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, PROCESSES, {}));
});

afterEach(() => {
  cleanup();
});

describe("the Running Processes card", () => {
  test("lists every running process with its role, its host and its release, and Valkey's", async () => {
    await renderInEnglish(<RunningProcesses />);

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(url.toString()).toContain(FLEET_PROCESSES_API_ROUTE);

    const rows: Array<string> = screen
      .getAllByTestId("fleet-process")
      .map(textOf);

    expect(rows).toHaveLength(3);
    expect(rows[0]).toContain("App");
    expect(rows[0]).toContain("oneuptime-app-6f7-q2");
    expect(rows[0]).toContain("10.0.1");
    expect(rows[1]).toContain("Worker");
    expect(rows[1]).toContain("oneuptime-worker-7d9f8-abcde");
    expect(rows[1]).toContain("9.9.0");
    expect(rows[2]).toContain("Global probes");

    expect(textOf(screen.getByTestId("fleet-processes-valkey"))).toContain(
      "8.1.10",
    );
  });

  test("says first when the processes do not all run one release", async () => {
    await renderInEnglish(<RunningProcesses />);

    expect(
      textOf(screen.getByTestId("fleet-processes-mixed-versions")),
    ).toContain("10.0.1 (2), 9.9.0 (1)");
  });

  test("folds away the processes that stopped reporting", async () => {
    await renderInEnglish(<RunningProcesses />);

    const stopped: HTMLElement = screen.getByTestId("fleet-process-stopped");

    expect(textOf(stopped)).toContain("oneuptime-telemetry-writer-0");
    expect(stopped.closest("details")).not.toBeNull();
    expect(stopped.closest("details")!.hasAttribute("open")).toBe(false);
    expect(textOf(stopped.closest("details")!)).toContain(
      "1 process stopped reporting in the last day",
    );
  });

  test("one release everywhere says nothing of releases; Valkey unread says so", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          ...PROCESSES,
          isMixedVersions: false,
          stoppedReporting: [],
          valkey: null,
        },
        {},
      ),
    );

    await renderInEnglish(<RunningProcesses />);

    expect(
      screen.queryByTestId("fleet-processes-mixed-versions"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("fleet-process-stopped"),
    ).not.toBeInTheDocument();
    expect(textOf(screen.getByTestId("fleet-processes-valkey"))).toBe(
      "Valkey's release could not be read.",
    );
  });

  test("a server that runs without Valkey says so, not that it could not be read", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        { ...PROCESSES, valkey: { configured: false } },
        {},
      ),
    );

    await renderInEnglish(<RunningProcesses />);

    expect(textOf(screen.getByTestId("fleet-processes-valkey"))).toBe(
      "This OneUptime runs without Valkey.",
    );
  });

  test("when Valkey could not be read, says only the answering process is listed", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          ...PROCESSES,
          source: "this-process",
          unavailableReason: "Valkey is not connected.",
        },
        {},
      ),
    );

    await renderInEnglish(<RunningProcesses />);

    expect(
      screen.getByTestId("fleet-processes-this-process-only"),
    ).toBeInTheDocument();
  });

  test("a refused read says why", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(500, { message: "Something broke" }, {}),
    );

    await renderInEnglish(<RunningProcesses />);

    expect(screen.getByTestId("fleet-processes-error")).toBeInTheDocument();
  });

  test("describeFleetVersions says each release and how many run it", () => {
    expect(
      describeFleetVersions([
        { version: "10.0.1", processes: 4 },
        { version: "9.9.0", processes: 1 },
      ]),
    ).toBe("10.0.1 (4), 9.9.0 (1)");
  });
});

describe("the support bundle card", () => {
  test("lists every section the bundle holds, the visitor addresses by name", async () => {
    await renderInEnglish(<SupportBundle />);

    const page: string = textOf(document.body);

    for (const content of SUPPORT_BUNDLE_CONTENTS) {
      expect(page).toContain(content.title);
    }

    expect(page).toContain("Visitor IP addresses");
  });
});
