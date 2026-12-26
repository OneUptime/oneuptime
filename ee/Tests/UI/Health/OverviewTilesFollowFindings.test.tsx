import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "Common/Types/JSON";
import {
  InstallationHealthFindingsContext,
  InstallationHealthFindingsState,
} from "@oneuptime/admin-dashboard/Utils/InstallationHealthFindings";
import HealthOverview from "../../../AdminDashboard/Health/Overview";

/*
 * THE ENTERPRISE EDITION'S TILES ARE EVERY EDITION'S, WITH ITS FIGURES
 * (#12795, #13561).
 *
 * The Health landing page draws a tile for each part of OneUptime on every
 * edition, coloured by the findings about it. The Enterprise overview draws
 * the same tiles, where Cluster health stood, with the live figures only it
 * reads - the database's size, Valkey's memory, how many queues are
 * healthy - and says Unreachable of a datastore that does not answer,
 * whatever is found. A tile is never green under a finding that needs
 * fixing.
 *
 * It links no other page: the side menu does.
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

const OVERVIEW: JSONObject = {
  summary: {
    postgres: { connected: true, databaseSizeInBytes: 2 * 1024 * 1024 * 1024 },
    clickhouse: { connected: true },
    redis: {
      connected: true,
      usedMemoryInBytes: 900 * 1024 * 1024,
      maxMemoryInBytes: 1024 * 1024 * 1024,
    },
    queues: {
      totalQueues: 2,
      healthyQueues: 2,
      failingQueues: 0,
      unavailableQueues: 0,
      failedJobs: 0,
    },
  },
};

function findingOf(
  id: string,
  level: InstallationHealthLevel,
): InstallationHealthFinding {
  return {
    id: id,
    level: level,
    title: id,
    words: id,
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
  } as unknown as InstallationHealthFinding;
}

function draw(state: InstallationHealthFindingsState | null): ReactElement {
  const overview: ReactElement = <HealthOverview />;

  return (
    <MemoryRouter>
      {state ? (
        <InstallationHealthFindingsContext.Provider value={state}>
          {overview}
        </InstallationHealthFindingsContext.Provider>
      ) : (
        overview
      )}
    </MemoryRouter>
  );
}

async function renderWith(
  state: InstallationHealthFindingsState | null,
): Promise<void> {
  render(draw(state));

  await screen.findByText("Components");
  // The figures come once the overview is read.
  await waitFor(() => {
    expect(screen.queryAllByTestId("health-tile-figure-loading")).toHaveLength(
      0,
    );
  });
}

// A tile, by the page it links.
function tileOf(href: string): HTMLElement {
  const tile: HTMLElement | null = document.querySelector(`a[href="${href}"]`);

  expect(tile).not.toBeNull();

  return tile as HTMLElement;
}

function statusOf(href: string): HTMLElement {
  return within(tileOf(href)).getByTestId("health-tile-status");
}

/*
 * A tile's figure as read: a value keeps its direction in a sentence with
 * isolate marks, and its unit with a no-break space.
 */
function figureOf(href: string): string {
  return (
    within(tileOf(href)).getByTestId("health-tile-figure").textContent || ""
  )
    .replace(/[\u2066-\u2069]/g, "")
    .replace(/\s+/g, " ");
}

beforeEach(() => {
  mockApiGet.mockReset();
  mockApiGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, OVERVIEW, {}));
});

afterEach(() => {
  cleanup();
});

describe("the Enterprise overview's tiles", () => {
  test("are every edition's eight, where Cluster health stood, with the figures only this edition reads", async () => {
    await renderWith({ kind: "answer", findings: [] });

    expect(screen.queryByText("Cluster health")).toBeNull();
    expect(screen.getAllByRole("link")).toHaveLength(8);
    expect(figureOf("/admin/health/postgres")).toBe("Database 2.0 GB");
    expect(figureOf("/admin/health/redis")).toBe("Memory 900 MB / 1.0 GB");
    expect(figureOf("/admin/health/queues")).toBe("2/2 queues healthy");

    for (const href of [
      "/admin/health/processes",
      "/admin/health/postgres",
      "/admin/health/clickhouse",
      "/admin/health/redis",
      "/admin/health/queues",
    ]) {
      expect(statusOf(href)).toHaveTextContent("Healthy");
    }
  });

  test("a datastore that answers, with a finding that needs fixing about it, is never green", async () => {
    await renderWith({
      kind: "answer",
      findings: [
        findingOf("valkey-evictions", InstallationHealthLevel.Fix),
        findingOf("clickhouse-disk", InstallationHealthLevel.Warn),
      ],
    });

    expect(statusOf("/admin/health/redis")).toHaveTextContent("1 needs fixing");
    // Its figure still says it answers.
    expect(tileOf("/admin/health/redis")).toHaveTextContent(/Memory/);
    expect(statusOf("/admin/health/clickhouse")).toHaveTextContent(
      "1 to watch",
    );
    expect(statusOf("/admin/health/postgres")).toHaveTextContent("Healthy");
    expect(statusOf("/admin/health/queues")).toHaveTextContent("Healthy");
  });

  test("a queue finding colours the queues' tile", async () => {
    await renderWith({
      kind: "answer",
      findings: [findingOf("queue-backlog", InstallationHealthLevel.Fix)],
    });

    expect(statusOf("/admin/health/queues")).toHaveTextContent(
      "1 needs fixing",
    );
  });

  test("a datastore that does not answer is Unreachable, finding or not, with no figure", async () => {
    mockApiGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          summary: {
            ...(OVERVIEW["summary"] as JSONObject),
            postgres: { connected: false },
            redis: {
              connected: true,
              usedMemoryInBytes: 1,
              // The queues' own Valkey does not answer.
              queueRedis: { connected: false },
            },
          },
        },
        {},
      ),
    );

    await renderWith({
      kind: "answer",
      findings: [findingOf("postgres", InstallationHealthLevel.Fix)],
    });

    expect(statusOf("/admin/health/postgres")).toHaveTextContent("Unreachable");
    expect(
      within(tileOf("/admin/health/postgres")).queryByTestId(
        "health-tile-figure",
      ),
    ).toBeNull();
    expect(statusOf("/admin/health/redis")).toHaveTextContent("Unreachable");
  });

  test("a server that runs without Valkey has no tile for it, and is never told that one is Unreachable", async () => {
    mockApiGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          summary: {
            ...(OVERVIEW["summary"] as JSONObject),
            redis: { connected: false, configured: false },
          },
        },
        {},
      ),
    );

    await renderWith({ kind: "answer", findings: [], isWithoutValkey: true });

    expect(document.querySelector('a[href="/admin/health/redis"]')).toBeNull();
    expect(screen.getAllByRole("link")).toHaveLength(7);

    cleanup();
    await renderWith({ kind: "failed" });

    expect(statusOf("/admin/health/redis")).toHaveTextContent("Not known");
  });

  test.each([
    ["outside the landing page", null],
    ["when what needs attention could not be read", { kind: "failed" }],
  ])(
    "%s, nothing is known of a part, and its figures still come",
    async (_when: string, state: unknown) => {
      await renderWith(state as InstallationHealthFindingsState | null);

      expect(statusOf("/admin/health/postgres")).toHaveTextContent("Not known");
      expect(figureOf("/admin/health/postgres")).toBe("Database 2.0 GB");
    },
  );

  test("reads its figures once while what needs attention is read, and again when a Re-check answers", async () => {
    const settle: () => Promise<void> = async (): Promise<void> => {
      await act(async () => {
        await Promise.resolve();
      });
    };
    const { rerender } = render(draw({ kind: "loading" }));

    await screen.findByText("Components");
    expect(mockApiGet).toHaveBeenCalledTimes(1);

    // The first check answers, then this browser's own finding comes.
    rerender(draw({ kind: "answer", findings: [], check: 0 }));
    await settle();
    rerender(
      draw({
        kind: "answer",
        findings: [
          findingOf(
            "live-updates-websocket-blocked",
            InstallationHealthLevel.Warn,
          ),
        ],
        check: 0,
      }),
    );
    await settle();

    expect(mockApiGet).toHaveBeenCalledTimes(1);

    // Re-check: its answer.
    rerender(
      draw({
        kind: "answer",
        findings: [findingOf("valkey-memory", InstallationHealthLevel.Warn)],
        check: 1,
      }),
    );
    await settle();

    expect(mockApiGet).toHaveBeenCalledTimes(2);

    // A Re-check whose read failed: the figures are read again all the same.
    rerender(draw({ kind: "failed", check: 2 }));
    await settle();

    expect(mockApiGet).toHaveBeenCalledTimes(3);
  });

  test("the overview links only its tiles' pages: the side menu is the way to the rest", async () => {
    await renderWith(null);

    expect(screen.queryByText("Explore")).toBeNull();
    expect(
      Array.from(document.querySelectorAll("a"))
        .map((link: HTMLAnchorElement): string | null => {
          return link.getAttribute("href");
        })
        .sort(),
    ).toEqual([
      "/admin/health/clickhouse",
      "/admin/health/delivery",
      "/admin/health/network",
      "/admin/health/postgres",
      "/admin/health/probes",
      "/admin/health/processes",
      "/admin/health/queues",
      "/admin/health/redis",
    ]);
  });
});
