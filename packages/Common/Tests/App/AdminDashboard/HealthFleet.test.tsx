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
 * THE FLEET (#12966), first on ONEUPTIME HEALTH > GLOBAL PROBES (#13563).
 *
 * Every global probe and global Runner in one table, on every edition: its
 * status as the pages it came from show it, its release against the
 * server's, when it was last seen, how many replicas of a probe report and
 * how busy they are, and the findings of OneUptime Health that name it,
 * each opening the overview. Above the table, how many of each report.
 * The fleet and the findings are what the server answers, stood in for.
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

import {
  AdminPageIndexEntry,
  getAdminPageIndexEntries,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminPageSearchIndex";
import {
  FLEET_API_ROUTE,
  FleetCard,
  getFleetSummary,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Fleet";
import { formatHealthDateTime } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/HealthTime";
import { INSTALLATION_HEALTH_API_ROUTE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { PROBE_REPLICAS_API_ROUTE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ProbeReplicas";
import HealthProbes from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Probes";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import {
  FleetGlobalProbe,
  InstallationFleet,
} from "../../../Types/InstallationHealth/InstallationFleet";
import { JSONObject } from "../../../Types/JSON";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { getJestSpyOn } from "../../Spy";

const ADMIN_SRC: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src",
);

const LOCALES_DIR: string = path.join(ADMIN_SRC, "Locales");

function readLocale(language: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function languageInstance(language: string = "en"): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: language,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [language]: { translation: readLocale(language) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

const FRANKFURT: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const TOKYO: string = "cccccccc-0000-4000-8000-0000000000cc";
const RUNNER: string = "bbbbbbbb-0000-4000-8000-0000000000bb";

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(Date.now() - minutes * 60 * 1000).toISOString();
};

/*
 * A Kubernetes install on 18.4.0: Frankfurt reports, on the last release,
 * from three replicas KEDA scales, one of them dropping results; Tokyo
 * stopped reporting an hour ago; the global Runner heartbeats.
 */
function fleet(): InstallationFleet {
  return {
    checkedAt: new Date().toISOString(),
    installKind: "kubernetes",
    serverVersion: "18.4.0",
    globalProbes: [
      {
        id: FRANKFURT,
        name: "Frankfurt",
        lastAlive: minutesAgo(0),
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.3.0",
        replicaCount: 3,
        unhealthyReplicaCount: 1,
        load: {
          monitorSlotsUsed: 50,
          monitorSlotsTotal: 80,
          syntheticSlotsUsed: 4,
          syntheticSlotsTotal: 4,
          devicePollSlotsUsed: 0,
          devicePollSlotsTotal: 0,
          resultsQueued: 7,
          resultsDropped: 340,
        },
        autoscaler: ProbeAutoscaler.Keda,
        maxReplicas: 10,
      },
      {
        id: TOKYO,
        name: "Tokyo",
        lastAlive: minutesAgo(60),
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.4.0",
        replicaCount: 0,
        unhealthyReplicaCount: 0,
        load: null,
        autoscaler: null,
        maxReplicas: null,
      },
    ],
    globalRunners: [
      {
        id: RUNNER,
        name: "Runner",
        lastAlive: minutesAgo(0),
        version: "18.4.0",
      },
    ],
  };
}

// What the overview's findings would say: two name Frankfurt, one Tokyo, one nothing here.
function findings(): JSONObject {
  const finding: (id: string, title: string) => JSONObject = (
    id: string,
    title: string,
  ): JSONObject => {
    return {
      id: id,
      level: "warn",
      title: title,
      words: title,
      fix: null,
      values: {},
      adminPath: null,
      guidePath: null,
      sentence: title,
      fixSentence: null,
    };
  };

  return {
    findings: [
      finding(`global-probe-release-${FRANKFURT}`, "Global probe release"),
      finding(`probe-replica-degraded-${FRANKFURT}`, "Probe replica health"),
      finding(`global-probe-disconnected-${TOKYO}`, "Global probe stopped"),
      finding("postgres-unreachable", "PostgreSQL"),
    ],
    checked: [],
    version: { version: "18.4.0" },
    products: null,
  };
}

function answerWith(data: {
  fleet?: InstallationFleet | HTTPErrorResponse;
  findings?: JSONObject | HTTPErrorResponse;
}): void {
  mockGet.mockImplementation(async (options: unknown): Promise<unknown> => {
    const url: string = (options as { url: URL }).url.toString();
    // No replica reported, for the Global Probes page's next card.
    const answer: InstallationFleet | JSONObject | HTTPErrorResponse =
      url.includes(FLEET_API_ROUTE)
        ? data.fleet || fleet()
        : url.includes(PROBE_REPLICAS_API_ROUTE)
          ? { checked: true, probes: [] }
          : data.findings || findings();

    return answer instanceof HTTPErrorResponse
      ? answer
      : new HTTPResponse<JSONObject>(
          200,
          JSON.parse(JSON.stringify(answer)) as JSONObject,
          {},
        );
  });
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function open(
  element: React.ReactElement = <FleetCard />,
  language: string = "en",
): Promise<void> {
  const instance: i18n = await languageInstance(language);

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
  return withoutIsolateMarks(element.textContent || "").replace(/\s+/g, " ");
};

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the fleet", () => {
  test("is read from its route, and the findings as the overview reads them", async () => {
    answerWith({});

    await open();

    const paths: Array<string> = mockGet.mock.calls.map(
      (call: Array<unknown>): string => {
        return new globalThis.URL((call[0] as { url: URL }).url.toString())
          .pathname;
      },
    );

    expect(
      paths.some((pathname: string): boolean => {
        return pathname.endsWith(FLEET_API_ROUTE);
      }),
    ).toBe(true);
    expect(
      paths.some((pathname: string): boolean => {
        return pathname.endsWith(INSTALLATION_HEALTH_API_ROUTE);
      }),
    ).toBe(true);
  });

  test("lists every global probe and global Runner, with its kind, status, release and last seen", async () => {
    answerWith({});

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);
    const tokyo: HTMLElement = screen.getByTestId(`fleet-row-${TOKYO}`);
    const runner: HTMLElement = screen.getByTestId(`fleet-row-${RUNNER}`);

    expect(text(frankfurt)).toContain("Frankfurt");
    expect(text(frankfurt)).toContain("Global probe");
    expect(text(frankfurt)).toContain("Connected");
    // An older release than the server's is marked, with how to update it.
    expect(
      within(frankfurt).getByTestId("fleet-release").dataset["release"],
    ).toBe("older");

    expect(text(tokyo)).toContain("Disconnected");
    expect(within(tokyo).getByTestId("fleet-release").dataset["release"]).toBe(
      "same",
    );

    expect(text(runner)).toContain("Global Runner");
    expect(text(runner)).toContain("Connected");
    expect(within(runner).getByTestId("fleet-last-seen")).toBeVisible();
  });

  /*
   * Five columns (#13563): seven did not fit a 1280-pixel screen, and the
   * last, Needs attention, was off to the right. When each last reported
   * is under its status; how busy a probe's replicas are, under them.
   */
  test("reads in five columns, when each last reported under its status", async () => {
    const answer: InstallationFleet = fleet();

    answerWith({ fleet: answer });

    await open();

    expect(
      within(screen.getByTestId("fleet-table"))
        .getAllByRole("columnheader")
        .map((header: HTMLElement): string => {
          return text(header).trim();
        }),
    ).toEqual(["Name", "Status", "Release", "Replicas", "Needs attention"]);

    const tokyo: HTMLElement = screen.getByTestId(`fleet-row-${TOKYO}`);
    const lastSeen: HTMLElement = within(tokyo).getByTestId("fleet-last-seen");

    // An hour ago, as how long ago; the moment itself on hover.
    expect(text(lastSeen)).toBe("Last reported 1 hour ago");
    expect(lastSeen).toHaveAttribute(
      "title",
      formatHealthDateTime(answer.globalProbes![1]!.lastAlive),
    );

    // Its replicas and how busy they are share a cell; one dash when it has neither.
    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);
    const replicasCell: HTMLElement = within(frankfurt)
      .getByTestId("fleet-replicas")
      .closest("td") as HTMLElement;

    expect(within(replicasCell).getByTestId("fleet-load")).toBeVisible();
    expect(within(tokyo).queryByTestId("fleet-replicas")).toBeNull();
    expect(within(tokyo).queryByTestId("fleet-load")).toBeNull();
  });

  test("says nothing of when a probe last reported when it never did: its status says so", async () => {
    const answer: InstallationFleet = fleet();

    answer.globalProbes![1]!.lastAlive = null;
    answerWith({ fleet: answer });

    await open();

    const tokyo: HTMLElement = screen.getByTestId(`fleet-row-${TOKYO}`);

    expect(text(tokyo)).toContain("Disconnected");
    expect(within(tokyo).queryByTestId("fleet-last-seen")).toBeNull();
  });

  test("says how many of a probe's replicas report, how many are in trouble, what scales them and how busy they are", async () => {
    answerWith({});

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);

    expect(text(within(frankfurt).getByTestId("fleet-replicas"))).toBe(
      "3 replicas reporting1 in troubleScaled by KEDA, up to 10",
    );
    expect(text(within(frankfurt).getByTestId("fleet-load"))).toBe(
      "Checks: 50 of 80Browser checks: 4 of 4340 results dropped",
    );
  });

  test("marks each row a finding names, opening the overview, where its fix is", async () => {
    answerWith({});

    await open();

    const frankfurt: HTMLElement = screen.getByTestId(`fleet-row-${FRANKFURT}`);
    const links: Array<HTMLElement> = within(
      within(frankfurt).getByTestId("fleet-findings"),
    ).getAllByRole("link");

    expect(
      links.map((link: HTMLElement): string => {
        return text(link);
      }),
    ).toEqual(["Global probe release", "Probe replica health"]);
    expect(links[0]!.getAttribute("href")).toBe(
      (RouteMap[PageMap.HEALTH] as Route).toString(),
    );

    expect(
      text(
        within(screen.getByTestId(`fleet-row-${TOKYO}`)).getByTestId(
          "fleet-findings",
        ),
      ),
    ).toBe("Global probe stopped");
    expect(
      within(screen.getByTestId(`fleet-row-${RUNNER}`)).queryByTestId(
        "fleet-findings",
      ),
    ).toBeNull();
  });

  test("still lists the fleet when the findings cannot be read", async () => {
    answerWith({
      findings: new HTTPErrorResponse(500, { message: "Busy" }, {}),
    });

    await open();

    expect(screen.getByTestId(`fleet-row-${FRANKFURT}`)).toBeVisible();
    expect(screen.queryByTestId("fleet-findings")).toBeNull();
  });

  test("says what could not be read", async () => {
    // A gateway's own failure: the server could not be reached, which no message explains.
    answerWith({
      fleet: new HTTPErrorResponse(502, {}, {}),
    });

    await open();

    expect(text(screen.getByTestId("fleet"))).toContain(
      "The fleet could not be read.",
    );
  });

  test("says why, in the server's words, when the server explains", async () => {
    answerWith({
      fleet: new HTTPErrorResponse(500, { message: "Busy" }, {}),
    });

    await open();

    expect(text(screen.getByTestId("fleet"))).toContain("Busy");
  });

  test("with PostgreSQL unread, says so rather than an empty fleet", async () => {
    answerWith({
      fleet: { ...fleet(), globalProbes: null, globalRunners: null },
    });

    await open();

    expect(screen.getByTestId("fleet-not-read")).toBeVisible();
  });

  test("a list that could not be read is said, beside the other, never left out as if empty", async () => {
    answerWith({
      fleet: { ...fleet(), globalRunners: null },
    });

    await open();

    expect(text(screen.getByTestId("fleet-part-not-read"))).toBe(
      "The global Runners could not be read.",
    );
    expect(screen.getByTestId(`fleet-row-${FRANKFURT}`)).toBeVisible();
    expect(screen.queryByTestId("fleet-summary-runners")).toBeNull();

    cleanup();
    answerWith({
      fleet: { ...fleet(), globalProbes: null, globalRunners: [] },
    });

    await open();

    expect(text(screen.getByTestId("fleet-part-not-read"))).toBe(
      "The global probes could not be read.",
    );
    expect(screen.queryByTestId("fleet-none")).toBeNull();
  });

  test("with nothing to list, says so, and counts nothing", async () => {
    answerWith({
      fleet: { ...fleet(), globalProbes: [], globalRunners: [] },
    });

    await open();

    expect(text(screen.getByTestId("fleet-none"))).toBe(
      "No global probe or global Runner yet.",
    );
    expect(screen.queryByTestId("fleet-summary")).toBeNull();
  });

  // While Runbooks and Code are off, no Runner is listed: never "0 of 0".
  test("a kind with none is not counted above the table", async () => {
    answerWith({
      fleet: { ...fleet(), globalRunners: [] },
    });

    await open();

    expect(text(screen.getByTestId("fleet-summary-probes"))).toBe(
      "1 of 2 global probes connected",
    );
    expect(screen.queryByTestId("fleet-summary-runners")).toBeNull();
    expect(screen.queryByTestId("fleet-part-not-read")).toBeNull();
  });
});

describe("the line above the table", () => {
  test("counts what is connected, what is behind and what runs another release", async () => {
    answerWith({});

    await open();

    expect(text(screen.getByTestId("fleet-summary-probes"))).toBe(
      "1 of 2 global probes connected",
    );
    expect(text(screen.getByTestId("fleet-summary-runners"))).toBe(
      "1 of 1 global Runner connected",
    );
    expect(text(screen.getByTestId("fleet-summary-releases"))).toBe(
      "1 on another release than this server",
    );
    expect(screen.queryByTestId("fleet-summary-behind")).toBeNull();
  });

  test("counts a probe behind as connected, and behind", () => {
    const behind: InstallationFleet = fleet();
    const now: Date = new Date();

    behind.globalProbes![0] = {
      ...behind.globalProbes![0]!,
      checksLateSince: minutesAgo(20),
      checksLastLateAt: minutesAgo(0),
      checksLastLateDueAt: minutesAgo(15),
    };

    expect(getFleetSummary(behind, now)).toEqual({
      probes: 2,
      probesConnected: 1,
      probesBehind: 1,
      runners: 1,
      runnersConnected: 1,
      onAnotherRelease: 1,
    });
  });
});

/*
 * A GLOBAL PROBE'S RELEASE, AS HEALTH > GLOBAL PROBES MARKS IT (#12026,
 * #13123): the release the probe reported, marked Older release or Newer
 * release against the server's, in the reader's language. Nothing is
 * marked while the probe reported none, or a build that is no release, or
 * while the server runs one. The page's table of the probes did this; the
 * fleet's does now (#13563), from what the route sends (FleetHealthRoute:
 * never the probe's 1.0.0 label).
 */
describe("a global probe's release", () => {
  const withReleases: (
    serverVersion: string,
    versions: Array<string | null>,
  ) => InstallationFleet = (
    serverVersion: string,
    versions: Array<string | null>,
  ): InstallationFleet => {
    const base: InstallationFleet = fleet();
    const first: FleetGlobalProbe = base.globalProbes![0]!;

    return {
      ...base,
      serverVersion: serverVersion,
      globalProbes: versions.map(
        (version: string | null, index: number): FleetGlobalProbe => {
          return {
            ...first,
            id: `probe-${index}`,
            name: `Probe ${index}`,
            version: version,
          };
        },
      ),
      globalRunners: [],
    };
  };

  const releaseOf: (index: number) => {
    release: string | undefined;
    version: string;
    mark: string | null;
  } = (
    index: number,
  ): { release: string | undefined; version: string; mark: string | null } => {
    const cell: HTMLElement = within(
      screen.getByTestId(`fleet-row-probe-${index}`),
    ).getByTestId("fleet-release");
    const mark: HTMLElement | null = within(cell).queryByTestId("version-mark");

    return {
      release: cell.dataset["release"],
      version: text(within(cell).getByTestId("version-text")),
      mark: mark ? text(mark) : null,
    };
  };

  test("is marked Older release or Newer release against the server's, and nothing else is", async () => {
    answerWith({
      fleet: withReleases("18.4.0", [
        "18.3.2",
        "18.5.0",
        "18.4.0",
        // A test build of the server's release.
        "18.4.0-test",
        // A build that is no release, as it said it.
        "unknown",
        // Never reported one.
        null,
      ]),
    });

    await open();

    expect([0, 1, 2, 3, 4, 5].map(releaseOf)).toEqual([
      { release: "older", version: "18.3.2", mark: "Older release" },
      { release: "newer", version: "18.5.0", mark: "Newer release" },
      { release: "same", version: "18.4.0", mark: null },
      { release: "same", version: "18.4.0-test", mark: null },
      { release: "unknown", version: "unknown", mark: null },
      { release: "unknown", version: "No release reported", mark: null },
    ]);
  });

  test.each(["", "unknown", "18.5.0-rc.1"])(
    "is not marked while the server runs %p, no release",
    async (serverVersion: string) => {
      answerWith({ fleet: withReleases(serverVersion, ["18.3.2"]) });

      await open();

      expect(releaseOf(0)).toEqual({
        release: "unknown",
        version: "18.3.2",
        mark: null,
      });
    },
  );

  test.each(["de", "fa", "ja"])(
    "is marked in the reader's language: %s",
    async (language: string) => {
      answerWith({ fleet: withReleases("18.4.0", ["18.3.2", "18.5.0"]) });

      await open(<FleetCard />, language);

      expect([releaseOf(0).mark, releaseOf(1).mark]).toEqual([
        String(readLocale(language)["Older release"]),
        String(readLocale(language)["Newer release"]),
      ]);
    },
  );
});

/*
 * ONE PAGE, GLOBAL PROBES (#13563): the fleet had a page of its own, beside
 * a table of the global probes whose name, status and release its rows
 * already said. The fleet comes first on Global Probes now, then each
 * probe's replicas, then what went wrong on each in the last 24 hours.
 */
describe("the page: OneUptime Health > Global Probes", () => {
  test("opens on the fleet, then each probe's replicas, with no second table of the probes", async () => {
    answerWith({});
    // No global probe to read the last 24 hours of: that card draws nothing.
    getJestSpyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 100,
    } as never);

    await open(<HealthProbes />);

    const fleetCard: HTMLElement = screen.getByTestId("fleet");
    const replicas: HTMLElement = screen.getByTestId("probe-replicas-none");

    expect(fleetCard).toBeVisible();
    expect(
      fleetCard.compareDocumentPosition(replicas) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Each global probe is a row of the fleet, and nowhere else on the page.
    expect(screen.getAllByTestId(`fleet-row-${FRANKFURT}`)).toHaveLength(1);
    expect(screen.getAllByText("Frankfurt")).toHaveLength(1);
    expect(screen.queryByText("Global probes")).toBeNull();
    expect(document.getElementById("admin-health-probes-table")).toBeNull();
  });

  test("is the Health menu's one entry for the global probes and Runners", async () => {
    await open(<HealthSideMenu />);

    expect(screen.getByText("Global Probes").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/probes",
    );
    expect(screen.queryByText("Fleet")).toBeNull();
  });

  test("/admin/health/fleet, the fleet's old address, opens it, replaced", () => {
    const app: string = fs.readFileSync(
      path.join(ADMIN_SRC, "App.tsx"),
      "utf8",
    );

    expect((RouteMap[PageMap.HEALTH_PROBES] as Route).toString()).toBe(
      "/admin/health/probes",
    );
    expect(app).not.toContain('import("./Pages/Health/Fleet")');

    const route: string = app.slice(app.indexOf('path="/admin/health/fleet"'));

    // Replaced, so Back skips the redirect.
    expect(route).toMatch(
      /^path="\/admin\/health\/fleet"\s*element=\{\s*<Navigate\s*replace=\{true\}\s*to=\{RouteMap\[PageMap\.HEALTH_PROBES\]\?\.toString\(\) \|\| ""\}\s*\/>/,
    );
  });

  test("Ctrl+K finds it by the fleet's words, as Global Probes", () => {
    const entries: Array<AdminPageIndexEntry> = getAdminPageIndexEntries([], {
      isBillingEnabled: false,
    });
    const probes: AdminPageIndexEntry | undefined = entries.find(
      (entry: AdminPageIndexEntry): boolean => {
        return entry.page === PageMap.HEALTH_PROBES;
      },
    );

    expect(probes?.title).toBe("Global Probes");
    expect(probes?.keywords).toEqual(
      expect.arrayContaining([
        "fleet",
        "global probes",
        "global runners",
        "replicas",
        "probe load",
        "autoscaler",
      ]),
    );
    expect(
      entries.filter((entry: AdminPageIndexEntry): boolean => {
        return entry.title === "Fleet";
      }),
    ).toEqual([]);
  });
});
