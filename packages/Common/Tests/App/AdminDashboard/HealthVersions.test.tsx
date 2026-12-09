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
 * ONEUPTIME HEALTH > VERSIONS (#12772): this server, every server process,
 * every global probe and its replicas, every global Runner, and each
 * datastore with its version, in one place. A part on another release than
 * the server is marked, with how to update it on this install. Read from
 * GET /admin/health/versions on every edition; what could not be read says
 * so, never that there is none.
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

import HealthVersions, {
  RELEASE_WORDS,
  VERSIONS_API_ROUTE,
  VERSIONS_COPY,
  VersionsCard,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Versions";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import {
  GLOBAL_PROBE_RELEASE_FIXES,
  GLOBAL_RUNNER_RELEASE_FIX,
  GLOBAL_RUNNER_RELEASE_FIX_ON,
  InstallationVersions,
} from "../../../Types/InstallationHealth/ComponentVersions";
import { INSTALLATION_HEALTH_ADMIN_PATHS } from "../../../Types/InstallationHealth/InstallationHealth";
import { PROCESS_MIXED_VERSIONS_FIXES } from "../../../Types/InstallationHealth/ProcessHealth";
import { JSONObject } from "../../../Types/JSON";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";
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

/*
 * A Kubernetes install on 18.4.0: one worker pod left on 18.3.2, a global
 * probe whose replicas did not all follow, one a probe started by hand on
 * an old release and now gone, a Runner on the server's release, and a
 * ClickHouse that did not answer.
 */
function upgradedHalfWay(): InstallationVersions {
  return {
    checkedAt: "2026-12-04T12:00:00.000Z",
    installKind: "kubernetes",
    server: { version: "18.4.0", build: "3f2a9c1", edition: "Community" },
    processes: [
      {
        role: "all",
        hostname: "oneuptime-app-7c9d-1",
        version: "18.4.0",
        build: "3f2a9c1",
        startedAt: "2026-12-04T11:40:00.000Z",
      },
      {
        role: "worker",
        hostname: "oneuptime-worker-5b8f-2",
        version: "18.3.2",
        build: null,
        startedAt: "2026-12-01T08:00:00.000Z",
      },
    ],
    globalProbes: [
      {
        id: "probe-eu",
        name: "Probe-EU",
        version: "18.4.0",
        isConnected: true,
        replicas: [
          { hostname: "probe-eu-5c2a", version: "18.3.2" },
          { hostname: "probe-eu-7d9f", version: "18.4.0" },
        ],
      },
      {
        id: "probe-asia",
        name: "Probe-Asia",
        version: "17.9.1",
        isConnected: false,
        replicas: [],
      },
    ],
    globalRunners: [
      {
        id: "runner-1",
        name: "Runner-1",
        version: "18.4.0",
        isConnected: true,
      },
    ],
    datastores: [
      { name: "PostgreSQL", version: "16.4" },
      { name: "ClickHouse", version: null },
      { name: "Valkey", version: "8.0.1" },
    ],
  };
}

const respond: (data: InstallationVersions | JSONObject) => void = (
  data: InstallationVersions | JSONObject,
): void => {
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      JSON.parse(JSON.stringify(data)) as JSONObject,
      {},
    ),
  );
};

async function renderIn(
  locale: string,
  element: React.ReactElement = <VersionsCard />,
): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

const text: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  return withoutIsolateMarks(element.textContent || "");
};

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the versions", () => {
  test("ask the versions route", async () => {
    respond(upgradedHalfWay());

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      new RegExp(`${VERSIONS_API_ROUTE}$`),
    );
  });

  test("the server, with its release, build and edition", async () => {
    respond(upgradedHalfWay());

    await renderIn("en");

    expect(text(screen.getByTestId("versions-server-release"))).toBe(
      "Release18.4.0",
    );
    expect(text(screen.getByTestId("versions-server-build"))).toBe(
      "Build3f2a9c1",
    );
    expect(text(screen.getByTestId("versions-server-edition"))).toBe(
      "EditionCommunity",
    );
  });

  test("a server process on an older release is marked, with how to update it here", async () => {
    respond(upgradedHalfWay());

    await renderIn("en");

    const app: HTMLElement = screen.getByTestId(
      "version-process-all-oneuptime-app-7c9d-1",
    );
    const worker: HTMLElement = screen.getByTestId(
      "version-process-worker-oneuptime-worker-5b8f-2",
    );

    expect(within(app).getByTestId("version-release")).toHaveAttribute(
      "data-release",
      "same",
    );
    expect(within(app).queryByTestId("version-mark")).toBeNull();
    expect(within(worker).getByTestId("version-release")).toHaveAttribute(
      "data-release",
      "older",
    );
    expect(text(within(worker).getByTestId("version-mark"))).toBe(
      "Older release",
    );
    expect(text(within(worker).getByTestId("version-fix"))).toBe(
      PROCESS_MIXED_VERSIONS_FIXES.kubernetes,
    );
  });

  test("every global probe, its replicas when it has more than one, and every global Runner", async () => {
    respond(upgradedHalfWay());

    await renderIn("en");

    const europe: HTMLElement = screen.getByTestId("version-probe-probe-eu");
    const oldReplica: HTMLElement = within(europe).getByTestId(
      "version-replica-probe-eu-5c2a",
    );

    expect(text(within(oldReplica).getByTestId("version-mark"))).toBe(
      "Older release",
    );
    expect(text(within(oldReplica).getByTestId("version-fix"))).toBe(
      "Run helm upgrade, and check that the probe's new pods start: kubectl rollout status deployment for the probe. A probe you started yourself: pull oneuptime/probe:18.4.0 and start it again.",
    );

    const asia: HTMLElement = screen.getByTestId("version-probe-probe-asia");

    expect(within(asia).getByTestId("version-disconnected")).toBeVisible();
    expect(within(asia).getByTestId("version-release")).toHaveAttribute(
      "data-release",
      "older",
    );

    const runner: HTMLElement = screen.getByTestId("version-runner-runner-1");

    expect(within(runner).getByTestId("version-release")).toHaveAttribute(
      "data-release",
      "same",
    );
  });

  /*
   * The standalone quickstart (#13059) updates probe-1 and global-runner
   * by downloading compose.quickstart.yml again and pulling: it has
   * neither npm run update nor Helm.
   */
  test("on the standalone quickstart, a probe and a Runner on an older release say the quickstart's own update", async () => {
    respond({
      ...upgradedHalfWay(),
      installKind: ServerInstallKind.DockerComposeQuickstart,
      globalRunners: [
        {
          id: "runner-1",
          name: "Runner-1",
          version: "18.3.2",
          isConnected: true,
        },
      ],
    });

    await renderIn("en");

    const oldReplica: HTMLElement = within(
      screen.getByTestId("version-probe-probe-eu"),
    ).getByTestId("version-replica-probe-eu-5c2a");
    const runner: HTMLElement = screen.getByTestId("version-runner-runner-1");

    expect(text(within(oldReplica).getByTestId("version-fix"))).toBe(
      fillTemplate(GLOBAL_PROBE_RELEASE_FIXES.quickstart, {
        serverRelease: "18.4.0",
      }),
    );
    // The quickstart's own words, read as getInstallKindWords reads any shape of them.
    const quickstartRunnerFix: string | undefined = (
      GLOBAL_RUNNER_RELEASE_FIX_ON as Readonly<
        Partial<Record<ServerInstallKind, string>>
      >
    )[ServerInstallKind.DockerComposeQuickstart];

    expect(quickstartRunnerFix).toBeDefined();
    expect(text(within(runner).getByTestId("version-fix"))).toBe(
      fillTemplate(quickstartRunnerFix!, { serverRelease: "18.4.0" }),
    );

    for (const fix of [oldReplica, runner]) {
      expect(text(within(fix).getByTestId("version-fix"))).not.toMatch(
        /npm|helm|kubectl|config\.env/,
      );
    }
  });

  test("each datastore with its version, and one that did not answer says so", async () => {
    respond(upgradedHalfWay());

    await renderIn("en");

    expect(text(screen.getByTestId("version-datastore-PostgreSQL"))).toBe(
      "PostgreSQL16.4",
    );
    expect(text(screen.getByTestId("version-datastore-ClickHouse"))).toBe(
      "ClickHouseDid not answer",
    );
    expect(text(screen.getByTestId("version-datastore-Valkey"))).toBe(
      "Valkey8.0.1",
    );
  });

  test("what could not be read says so, never that there is none", async () => {
    respond({
      ...upgradedHalfWay(),
      processes: null,
      globalProbes: null,
      globalRunners: [],
    });

    await renderIn("en");

    expect(screen.getByTestId("versions-processes-not-read")).toHaveTextContent(
      VERSIONS_COPY.processesNotRead,
    );
    expect(screen.getByTestId("versions-probes-not-read")).toHaveTextContent(
      VERSIONS_COPY.notRead,
    );
    expect(screen.getByTestId("versions-runners-none")).toHaveTextContent(
      VERSIONS_COPY.globalRunnersNone,
    );
  });

  test("a server on a pre-release build marks nothing", async () => {
    respond({
      ...upgradedHalfWay(),
      server: { version: "18.5.0-rc.1", build: null, edition: "Community" },
    });

    await renderIn("en");

    expect(screen.queryAllByTestId("version-mark")).toEqual([]);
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

    expect(screen.getByTestId("versions")).toHaveTextContent(
      "Only master admins can see this.",
    );

    respond(upgradedHalfWay());

    await act(async () => {
      screen.getByTestId("refresh-button").click();
    });
    await flush();

    expect(screen.getByTestId("versions-server")).toBeVisible();
  });

  test("an answer that is not one says so too", async () => {
    respond({ html: "<p>proxy error</p>" });

    await renderIn("en");

    expect(screen.getByTestId("versions")).toHaveTextContent(
      VERSIONS_COPY.loadFailed,
    );
  });
});

describe("the page", () => {
  test("is OneUptime Health > Versions, where the version findings link, and the Health menu opens it", async () => {
    respond(upgradedHalfWay());

    await renderIn("en", <HealthVersions />);

    expect(screen.getByTestId("versions")).toBeVisible();
    expect((RouteMap[PageMap.HEALTH_VERSIONS] as Route).toString()).toBe(
      INSTALLATION_HEALTH_ADMIN_PATHS.versions,
    );

    cleanup();
    await renderIn("en", <HealthSideMenu />);

    expect(screen.getByText("Versions").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/versions",
    );
  });

  /*
   * Every edition gets it from the Health menu, OneUptime Health's only menu
   * since the landing page's grid of tools, where it came after Processes,
   * went (#12795).
   */
  test("is in the Health menu of every edition, after Processes", async () => {
    await renderIn("en", <HealthSideMenu />);

    const processes: HTMLElement = screen
      .getByText("Processes")
      .closest("a") as HTMLElement;
    const versions: HTMLElement = screen
      .getByText("Versions")
      .closest("a") as HTMLElement;

    expect(
      processes.compareDocumentPosition(versions) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});

// Every word the page can show: its description went with the grid (#12795).
const PAGE_WORDS: Array<string> = [
  "Versions",
  ...Object.values(VERSIONS_COPY),
  ...Object.values(RELEASE_WORDS),
  ...Object.values(PROCESS_MIXED_VERSIONS_FIXES),
  ...Object.values(GLOBAL_PROBE_RELEASE_FIXES),
  GLOBAL_RUNNER_RELEASE_FIX,
  ...Object.values(GLOBAL_RUNNER_RELEASE_FIX_ON),
];

/*
 * The words a language says as English does, as the Admin Dashboard's guard
 * lets it (AdminOwnPagesStringsLocales): "Datastores" is a loanword in these
 * languages, German says "Build" and "Edition" and French "Versions" as
 * English does.
 */
const SAME_AS_ENGLISH_IN: Readonly<Record<string, ReadonlyArray<string>>> = {
  de: ["Build", "Edition"],
  fr: ["Versions", "Datastores"],
  pt: ["Datastores"],
  nl: ["Datastores"],
};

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
        expect({
          language,
          words,
          same:
            locale[words] === words &&
            !(SAME_AS_ENGLISH_IN[language] || []).includes(words),
        }).toEqual({
          language,
          words,
          same: false,
        });
      }
    },
  );
});
