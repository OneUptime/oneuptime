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
import React from "react";
import { getJestSpyOn } from "../../Spy";
import GlobalProbeRecentProblems from "../../../../App/FeatureSet/AdminDashboard/src/Components/Probe/GlobalProbeRecentProblems";
import Probe from "../../../Models/DatabaseModels/Probe";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { JSONObject } from "../../../Types/JSON";
import {
  PROBE_RECENT_PROBLEMS_COPY,
  PROBE_RECENT_PROBLEMS_TEST_ID,
  PROBE_STARTUP_SETTINGS_TEST_ID,
} from "../../../UI/Components/Probe/ProbeRecentProblemsCards";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * WHAT WENT WRONG ON THE GLOBAL PROBES, ON HEALTH > GLOBAL PROBES (#12964).
 *
 * Under the global probes' table, Recent Problems names each global probe
 * that sent one in the last 24 hours, over what it sent, and Startup
 * Settings shows each one's - read for a master admin
 * (GET /probe/:id/global-recent-problems). A probe that could not be read
 * says why under its name. Nothing is drawn while there is no global
 * probe. The words are the Admin Dashboard's English locale.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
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

const AMSTERDAM_ID: string = "bbbbbbbb-0000-4000-8000-0000000000bb";
const BERLIN_ID: string = "cccccccc-0000-4000-8000-0000000000cc";

function probe(id: string, name: string): Probe {
  const each: Probe = new Probe();
  each._id = id;
  each.name = name;
  return each;
}

function replica(overrides: JSONObject = {}): JSONObject {
  return {
    instanceId: "global-probe-0",
    hostname: "global-probe-0",
    receivedAt: "2026-12-04T10:13:00.000Z",
    startupSettings: '{\n  "proxy": {\n    "configured": false\n  }\n}',
    lines: [],
    disconnections: [
      {
        from: "2026-12-04T10:02:00.000Z",
        to: "2026-12-04T10:12:00.000Z",
        failedRequestCount: 20,
        stalledAt: "WaitingForServerResponse",
        error: "timeout of 45000ms exceeded",
        selfTest: null,
      },
    ],
    ...overrides,
  };
}

let globalProbes: Array<Probe>;
let answers: Record<string, HTTPResponse<JSONObject> | HTTPErrorResponse>;
let requested: Array<string>;
let listQueries: Array<JSONObject>;

beforeEach(() => {
  globalProbes = [probe(AMSTERDAM_ID, "Amsterdam"), probe(BERLIN_ID, "Berlin")];
  answers = {
    [AMSTERDAM_ID]: new HTTPResponse<JSONObject>(
      200,
      { replicas: [replica()] },
      {},
    ),
    // Sent nothing wrong, and no startup settings: an older release.
    [BERLIN_ID]: new HTTPResponse<JSONObject>(200, { replicas: [] }, {}),
  };
  requested = [];
  listQueries = [];

  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (request: unknown): Promise<ListResult<Probe>> => {
      listQueries.push((request as { query: JSONObject }).query);

      return {
        data: globalProbes,
        count: globalProbes.length,
        skip: 0,
        limit: 100,
      };
    },
  );

  getJestSpyOn(API, "get").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const url: string = (options as { url: URL }).url.toString();
      requested.push(url);

      const id: string | undefined = Object.keys(answers).find(
        (each: string) => {
          return url.includes(each);
        },
      );

      return id ? answers[id] : new HTTPErrorResponse(404, {}, {});
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function draw(): Promise<void> {
  const instance: i18n = await englishInstance();

  render(
    <I18nextProvider i18n={instance}>
      <GlobalProbeRecentProblems />
    </I18nextProvider>,
  );

  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

function textOf(testId: string): string {
  return withoutIsolateMarks(
    screen.getByTestId(testId).textContent || "",
  ).replace(/\u00a0/g, " ");
}

describe("recent problems of the global probes, on Health > Global Probes", () => {
  test("asks for the global probes, and each one's for a master admin", async () => {
    await draw();

    expect(listQueries).toHaveLength(1);
    expect(listQueries[0]!["isGlobalProbe"]).toBe(true);
    expect(requested).toHaveLength(2);
    expect(requested[0]).toContain(
      `/probe/${AMSTERDAM_ID}/global-recent-problems`,
    );
    expect(requested[1]).toContain(
      `/probe/${BERLIN_ID}/global-recent-problems`,
    );
  });

  test("names each global probe that sent one, over what it sent", async () => {
    await draw();

    const problems: string = textOf(PROBE_RECENT_PROBLEMS_TEST_ID);

    expect(problems).toContain("Amsterdam");
    expect(problems).toMatch(/Could not reach OneUptime from .+ to .+\./);
    expect(problems).toContain("20 requests failed.");
    expect(problems).toContain(
      "The probe's requests reached OneUptime, which did not answer in time.",
    );
    // Berlin sent nothing wrong: not listed.
    expect(problems).not.toContain("Berlin");
    expect(
      screen.getByText(PROBE_RECENT_PROBLEMS_COPY.fleetProblemsDescription),
    ).toBeInTheDocument();
  });

  test("shows each one's startup settings, and says which sent none", async () => {
    await draw();

    const settings: string = textOf(PROBE_STARTUP_SETTINGS_TEST_ID);

    expect(settings).toContain("Amsterdam");
    expect(settings).toContain('"configured": false');
    expect(settings).toContain("Berlin");
    expect(textOf("probe-startup-settings-none")).toBe(
      PROBE_RECENT_PROBLEMS_COPY.noSettings,
    );
  });

  test("a probe that could not be read says why, under its name", async () => {
    answers[BERLIN_ID] = new HTTPErrorResponse(
      500,
      { message: "Valkey is not reachable." },
      {},
    );

    await draw();

    const problems: string = textOf(PROBE_RECENT_PROBLEMS_TEST_ID);

    expect(problems).toContain("Berlin");
    expect(problems).toContain("Valkey is not reachable.");
  });

  test("none of them sent anything: says so", async () => {
    answers[AMSTERDAM_ID] = new HTTPResponse<JSONObject>(
      200,
      { replicas: [] },
      {},
    );

    await draw();

    expect(textOf("probe-recent-problems-none")).toContain(
      PROBE_RECENT_PROBLEMS_COPY.noProblems,
    );
  });

  test("draws nothing while there is no global probe", async () => {
    globalProbes = [];

    await draw();

    expect(requested).toHaveLength(0);
    expect(screen.queryByTestId(PROBE_RECENT_PROBLEMS_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(PROBE_STARTUP_SETTINGS_TEST_ID)).toBeNull();
  });
});
