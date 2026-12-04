import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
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
 * THE CLUSTER HEALTH TILES AGREE WITH WHAT NEEDS ATTENTION (#12795).
 *
 * The Enterprise overview sits under What needs attention on the Health
 * landing page. A tile used to be green "Operational" whenever its datastore
 * answered, right under a finding that said it needed fixing. Now a
 * datastore is Operational only while it answers and nothing about it is
 * listed; a finding gives the tile its level, and that it answers moves to
 * the line under it. While nothing is known of the findings, whether it
 * answers is all a tile says, as before.
 *
 * It links no other page either: the side menu does.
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

async function renderWith(
  state: InstallationHealthFindingsState | null,
): Promise<void> {
  const overview: ReactElement = <HealthOverview />;

  render(
    <MemoryRouter>
      {state ? (
        <InstallationHealthFindingsContext.Provider value={state}>
          {overview}
        </InstallationHealthFindingsContext.Provider>
      ) : (
        overview
      )}
    </MemoryRouter>,
  );

  await screen.findByText("Cluster health");
}

// A tile, by the page it links.
function tileOf(href: string): HTMLElement {
  const tile: HTMLElement | null = document.querySelector(`a[href="${href}"]`);

  expect(tile).not.toBeNull();

  return tile as HTMLElement;
}

beforeEach(() => {
  mockApiGet.mockReset();
  mockApiGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, OVERVIEW, {}));
});

afterEach(() => {
  cleanup();
});

describe("the Cluster health tiles", () => {
  test("a datastore that answers, with a finding that needs fixing about it, is never green", async () => {
    await renderWith({
      kind: "answer",
      findings: [
        findingOf("valkey-evictions", InstallationHealthLevel.Fix),
        findingOf("clickhouse-disk", InstallationHealthLevel.Warn),
      ],
    });

    const valkey: HTMLElement = tileOf("/admin/health/redis");

    expect(within(valkey).getByText("Needs fixing")).toBeInTheDocument();
    expect(within(valkey).queryByText("Operational")).toBeNull();
    // That it answers moves to the line under the status.
    expect(valkey).toHaveTextContent(/Reachable/);

    const clickhouse: HTMLElement = tileOf("/admin/health/clickhouse");

    expect(within(clickhouse).getByText("Warning")).toBeInTheDocument();

    // Nothing listed about PostgreSQL or the queues.
    expect(
      within(tileOf("/admin/health/postgres")).getByText("Operational"),
    ).toBeInTheDocument();
    expect(
      within(tileOf("/admin/health/queues")).getByText("Healthy"),
    ).toBeInTheDocument();
  });

  test("a queue finding colours the queues' tile", async () => {
    await renderWith({
      kind: "answer",
      findings: [findingOf("queue-backlog", InstallationHealthLevel.Fix)],
    });

    expect(
      within(tileOf("/admin/health/queues")).getByText("Needs fixing"),
    ).toBeInTheDocument();
  });

  test("a datastore that does not answer is Unreachable, finding or not", async () => {
    mockApiGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          summary: {
            ...(OVERVIEW["summary"] as JSONObject),
            postgres: { connected: false },
          },
        },
        {},
      ),
    );

    await renderWith({
      kind: "answer",
      findings: [findingOf("postgres", InstallationHealthLevel.Fix)],
    });

    const postgres: HTMLElement = tileOf("/admin/health/postgres");

    expect(within(postgres).getByText("Unreachable")).toBeInTheDocument();
    expect(postgres).not.toHaveTextContent(/Reachable ·/);
  });

  test.each([
    ["outside the landing page", null],
    ["while the findings are read", { kind: "loading" }],
    ["when they could not be read", { kind: "failed" }],
  ])(
    "%s, a datastore that answers is Operational, as before",
    async (_when: string, state: unknown) => {
      await renderWith(state as InstallationHealthFindingsState | null);

      for (const href of [
        "/admin/health/postgres",
        "/admin/health/clickhouse",
        "/admin/health/redis",
      ]) {
        expect(
          within(tileOf(href)).getByText("Operational"),
        ).toBeInTheDocument();
      }
    },
  );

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
      "/admin/health/postgres",
      "/admin/health/queues",
      "/admin/health/redis",
    ]);
  });
});
