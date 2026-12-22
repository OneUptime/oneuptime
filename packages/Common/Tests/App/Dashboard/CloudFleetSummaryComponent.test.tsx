import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";

/*
 * The strip asks the server for its numbers in one request (POST
 * /cloud-resource/app-platforms-summary, #12437), sent with the headers
 * every read of the Dashboard sends. The headers are ModelAPI's, stubbed
 * inline because jest.mock is hoisted above the imports; the request is
 * answered at the network's edge (API.fetch) from a fleet each test
 * describes, as the server would answer it.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: (): Record<string, string> => {
        return { tenantid: "project-12437" };
      },
    },
  };
});

import CloudFleetSummary from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudFleetSummary";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import persianLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fa.json";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  appPlatformsSummaryToJSON,
  summarizeAppPlatformsEnvironments,
} from "../../../Types/Cloud/AppPlatformsSummary";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";

const LATIN_DIGIT: RegExp = /[0-9]/;

interface FleetCounts {
  total: number;
  connected: number;
  // Environments that never reported (no lastSeenAt).
  waiting?: number | undefined;
  byProvider: Record<string, number>;
  liveInstances: number;
  apps?: number | undefined;
  runningApps?: number | undefined;
  deploys?: number | undefined;
}

// What the strip sent: the method, the path, the body and the headers.
interface SentRequest {
  method: unknown;
  path: string;
  data: unknown;
  headers: unknown;
}

const sent: Array<SentRequest> = [];

type Answer = () => Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>;

// How the request is answered; a fleet by default.
let answer: Answer;

/*
 * The server's answer for a fleet: its environments split by whether they
 * report as the server splits them (summarizeAppPlatformsEnvironments), so
 * a test describes a fleet rather than an answer.
 */
function fleet(counts: FleetCounts): Answer {
  return async (): Promise<HTTPResponse<JSONObject>> => {
    return new HTTPResponse<JSONObject>(
      200,
      appPlatformsSummaryToJSON({
        liveWindowMinutes: 15,
        deploysWindowHours: 24,
        ...summarizeAppPlatformsEnvironments({
          total: counts.total,
          connected: counts.connected,
          waiting: counts.waiting || 0,
          byProvider: { aws: 0, gcp: 0, azure: 0, ...counts.byProvider },
        }),
        liveInstances: counts.liveInstances,
        apps: counts.apps || 0,
        runningApps: counts.runningApps || 0,
        deploys: counts.deploys || 0,
      }),
      {},
    );
  };
}

// Let the answered request settle before asserting on what is not drawn.
async function settle(): Promise<void> {
  await new Promise((resolve: (value: unknown) => void): void => {
    setTimeout(resolve, 0);
  });
}

beforeEach(() => {
  sent.length = 0;
  answer = fleet({
    total: 0,
    connected: 0,
    byProvider: {},
    liveInstances: 0,
  });

  jest.spyOn(API, "fetch").mockImplementation((async (options: {
    method: unknown;
    url: unknown;
    data?: unknown;
    headers?: unknown;
  }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
    sent.push({
      method: options.method,
      path: String(options.url).replace(/^[a-z]+:\/\/[^/]+/, ""),
      data: options.data,
      headers: options.headers,
    });

    return await answer();
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("CloudFleetSummary", () => {
  test("renders one tile per summary entry from the counts it fetched", async () => {
    answer = fleet({
      total: 5,
      connected: 5,
      byProvider: { aws: 4, gcp: 1 },
      liveInstances: 12,
      apps: 8,
      runningApps: 7,
      deploys: 3,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    expect(screen.getAllByTestId("cloud-fleet-summary-tile")).toHaveLength(4);

    expect(screen.getByText("Apps")).toBeInTheDocument();
    expect(screen.getByText("8")).toBeInTheDocument();
    expect(screen.getByText("1 not reporting")).toBeInTheDocument();

    expect(screen.getByText("Environments")).toBeInTheDocument();
    expect(screen.getByText("5")).toBeInTheDocument();
    const breakdown: HTMLElement = screen.getAllByTestId(
      "cloud-fleet-summary-tile-sublabel",
    )[1]!;
    expect(breakdown).toHaveTextContent("4 AWS · 1 Google Cloud");
    /*
     * Each provider is one part that never breaks ("1 Google" over "Cloud"
     * read as two things); a narrow tile wraps between the parts.
     */
    const parts: Array<HTMLElement> = Array.from(
      breakdown.querySelectorAll(
        "[data-testid='cloud-fleet-summary-tile-sublabel-part']",
      ),
    );
    expect(
      parts.map((part: HTMLElement): string => {
        return part.textContent || "";
      }),
    ).toEqual(["4 AWS", "1 Google Cloud"]);
    for (const part of parts) {
      expect(part).toHaveClass("whitespace-nowrap");
    }
    // Still isolated, so a right-to-left page keeps the list's order.
    expect(breakdown.querySelector("bdi")).not.toBeNull();
    expect(breakdown.querySelector("bdi")!.contains(parts[0]!)).toBe(true);

    expect(screen.getByText("Deploys")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(screen.getByText("in the last 24 hours")).toBeInTheDocument();

    /*
     * The title's last word is held to its (i) (CloudStatTileTitle), so
     * the title is read whole from its block.
     */
    expect(
      screen
        .getAllByTestId("cloud-fleet-summary-tile-title")
        .map((title: HTMLElement): string => {
          return title.textContent || "";
        }),
    ).toEqual(["Apps", "Environments", "Deploys", "Live instances"]);
    expect(screen.getByText("12")).toBeInTheDocument();
    expect(screen.getByText("seen in the last 15 min")).toBeInTheDocument();
  });

  test("names the disconnected environments first, over the providers", async () => {
    answer = fleet({
      total: 5,
      connected: 3,
      byProvider: { aws: 4, gcp: 1 },
      liveInstances: 2,
      apps: 2,
      runningApps: 2,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    // Disconnected is derived: total - connected, never a request of its own.
    expect(screen.getByText("2 environments disconnected")).toBeInTheDocument();
    expect(screen.queryByText(/AWS/)).not.toBeInTheDocument();
    expect(screen.getByText("all running")).toBeInTheDocument();
  });

  /*
   * #9751: "2 environments disconnected" linked nowhere, and All
   * Environments could not be filtered to them. The line now opens the
   * list with its Status chip on Disconnected; the tile's number, every
   * environment, stays no link.
   */
  test("the disconnected line opens All Environments on those, and only it", async () => {
    answer = fleet({
      total: 5,
      connected: 3,
      byProvider: { aws: 5 },
      liveInstances: 2,
      apps: 2,
      runningApps: 2,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    const links: Array<HTMLElement> = screen
      .getAllByTestId("cloud-fleet-summary-tile-sublabel")
      .filter((line: HTMLElement): boolean => {
        return line.tagName === "A";
      });

    expect(links).toHaveLength(1);
    expect(links[0]).toHaveTextContent("2 environments disconnected");
    expect(links[0]).toHaveAttribute(
      "title",
      "Show which environments are disconnected",
    );

    const href: string = links[0]!.getAttribute("href") || "";

    expect(href).toContain("/app-platforms/environments");
    expect(decodeURIComponent(href)).toContain(
      '"environmentStatus":["disconnected"]',
    );
  });

  test("with none gone quiet, no line opens anything", async () => {
    answer = fleet({
      total: 4,
      connected: 3,
      waiting: 1,
      byProvider: { aws: 4 },
      liveInstances: 2,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    expect(
      screen.getByText("1 environment waiting for first data"),
    ).toBeInTheDocument();
    expect(
      screen
        .getAllByTestId("cloud-fleet-summary-tile-sublabel")
        .filter((line: HTMLElement): boolean => {
          return line.tagName === "A";
        }),
    ).toHaveLength(0);
  });

  /*
   * An environment that has never sent anything is new, not broken: grey
   * and "Waiting" on its platform's card, so the strip does not count it
   * disconnected either. It said "2 environments disconnected" over a card
   * that showed one disconnected and one waiting (#5511's UI review).
   */
  test("counts an environment that never reported as waiting, not disconnected", async () => {
    answer = fleet({
      total: 6,
      connected: 4,
      waiting: 1,
      byProvider: { aws: 2, gcp: 2, azure: 2 },
      liveInstances: 7,
      apps: 6,
      runningApps: 4,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    // The quiet one comes first; the waiting one is not called disconnected.
    expect(screen.getByText("1 environment disconnected")).toBeInTheDocument();
    expect(screen.queryByText(/waiting/)).not.toBeInTheDocument();
  });

  test("says how many wait for their first data when none went quiet", async () => {
    answer = fleet({
      total: 3,
      connected: 1,
      waiting: 2,
      byProvider: { aws: 3 },
      liveInstances: 1,
      apps: 1,
      runningApps: 1,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(
        screen.getByText("2 environments waiting for first data"),
      ).toBeInTheDocument();
    });

    expect(screen.queryByText(/disconnected/)).not.toBeInTheDocument();
  });

  test("never counts more waiting environments than are not connected", async () => {
    // A connected row whose lastSeenAt is not written yet is not waiting.
    answer = fleet({
      total: 2,
      connected: 2,
      waiting: 1,
      byProvider: { gcp: 2 },
      liveInstances: 2,
      apps: 2,
      runningApps: 2,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByText("2 Google Cloud")).toBeInTheDocument();
    });

    expect(screen.queryByText(/waiting/)).not.toBeInTheDocument();
    expect(screen.queryByText(/disconnected/)).not.toBeInTheDocument();
  });

  /*
   * It asked eleven: four counts of the environments, one a cloud, one of
   * the instances, and the ids of every environment, the first 10,000,
   * posted back three times as an IN list to count their apps (#12437).
   * The server counts them all now, each as the reader may read it
   * (AppPlatformsSummaryReader, whose reads its own test holds).
   */
  test("asks the server once, in the strip's windows, with the Dashboard's headers", async () => {
    answer = fleet({
      total: 2,
      connected: 2,
      byProvider: { azure: 2 },
      liveInstances: 0,
      apps: 3,
      runningApps: 1,
      deploys: 1,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    expect(sent).toEqual([
      {
        method: HTTPMethod.POST,
        path: "/api/cloud-resource/app-platforms-summary",
        data: { liveWindowMinutes: 15, deploysWindowHours: 24 },
        headers: { tenantid: "project-12437" },
      },
    ]);
    expect(screen.getByText("2 not reporting")).toBeInTheDocument();
    expect(screen.getByText("2 Azure")).toBeInTheDocument();
  });

  test("renders nothing while there are no environments to summarise", async () => {
    const { container } = render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(sent).toHaveLength(1);
    });
    await settle();

    expect(screen.queryByTestId("cloud-fleet-summary")).not.toBeInTheDocument();
    expect(container).toBeEmptyDOMElement();
  });

  test.each([
    [
      "the server refuses",
      async (): Promise<HTTPErrorResponse> => {
        return new HTTPErrorResponse(500, { message: "Server down." }, {});
      },
    ],
    [
      "the network is down",
      async (): Promise<never> => {
        throw new Error("network down");
      },
    ],
    [
      "the answer holds no summary",
      async (): Promise<HTTPResponse<JSONObject>> => {
        return new HTTPResponse<JSONObject>(200, { count: 3 }, {});
      },
    ],
    [
      "a count in the answer is not one",
      async (): Promise<HTTPResponse<JSONObject>> => {
        const whole: HTTPResponse<JSONObject> | HTTPErrorResponse = await fleet(
          {
            total: 3,
            connected: 3,
            byProvider: { aws: 3 },
            liveInstances: 1,
          },
        )();

        return new HTTPResponse<JSONObject>(
          200,
          { ...(whole.data as JSONObject), environments: -3 },
          {},
        );
      },
    ],
  ])(
    "renders nothing, and does not throw, when %s",
    async (_: string, failure: Answer) => {
      answer = failure;

      const { container } = render(<CloudFleetSummary />);

      await waitFor(() => {
        expect(sent).toHaveLength(1);
      });
      await settle();

      expect(
        screen.queryByTestId("cloud-fleet-summary"),
      ).not.toBeInTheDocument();
      expect(container).toBeEmptyDOMElement();
    },
  );

  test("refetches when the refresh token changes", async () => {
    answer = fleet({
      total: 1,
      connected: 1,
      byProvider: { aws: 1 },
      liveInstances: 0,
    });

    const { rerender } = render(<CloudFleetSummary refreshToken={1} />);

    await waitFor(() => {
      expect(screen.getByTestId("cloud-fleet-summary")).toBeInTheDocument();
    });

    expect(sent).toHaveLength(1);

    answer = fleet({
      total: 2,
      connected: 2,
      byProvider: { aws: 2 },
      liveInstances: 0,
    });

    rerender(<CloudFleetSummary refreshToken={2} />);

    await waitFor(() => {
      expect(screen.getByText("2 AWS")).toBeInTheDocument();
    });

    // One request a refresh, as on the first load.
    expect(sent).toHaveLength(2);
  });
});

/*
 * The strip is App Platforms' first card, and a German reader read it in
 * English: its titles were drawn as the summary names them, never looked
 * up. Drawn here with the Dashboard's own German words, through the same
 * i18next instance the page's sentences go through. Last in the file: it
 * sets the global instance's language.
 */
describe("CloudFleetSummary in the reader's language", () => {
  test("draws every title and line under it in German, each translated title saying its language", async () => {
    await i18next.use(initReactI18next).init({
      lng: "de",
      fallbackLng: false,
      resources: { de: { translation: germanLocale } },
      keySeparator: false,
      nsSeparator: false,
      interpolation: { escapeValue: false },
    });

    answer = fleet({
      total: 6,
      connected: 4,
      byProvider: { aws: 2, gcp: 2, azure: 2 },
      liveInstances: 3,
      apps: 9,
      runningApps: 7,
      deploys: 4,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getAllByTestId("cloud-fleet-summary-tile")).toHaveLength(4);
    });

    const tiles: Array<HTMLElement> = screen.getAllByTestId(
      "cloud-fleet-summary-tile",
    );
    const titles: Array<string> = tiles.map((tile: HTMLElement): string => {
      return tile.querySelector("span")!.textContent || "";
    });

    expect(titles).toEqual([
      "Apps",
      "Umgebungen",
      "Deployments",
      "Aktive Instanzen",
    ]);
    // "Apps" reads the same in German, so it claims no language of its own.
    expect(tiles[0]!.querySelector("span")).not.toHaveAttribute("lang");
    tiles.slice(1).forEach((tile: HTMLElement): void => {
      expect(tile.querySelector("span")).toHaveAttribute("lang", "de");
    });

    const sublabels: Array<string> = screen
      .getAllByTestId("cloud-fleet-summary-tile-sublabel")
      .map((line: HTMLElement): string => {
        return line.textContent || "";
      });

    expect(sublabels).toEqual([
      "2 melden nicht",
      "2 Umgebungen getrennt",
      "in den letzten 24\u00A0Stunden",
      "in den letzten 15\u00A0Min. gesehen",
    ]);
  });

  test("draws the empty and all-well lines in German too", async () => {
    await i18next.use(initReactI18next).init({
      lng: "de",
      fallbackLng: false,
      resources: { de: { translation: germanLocale } },
      keySeparator: false,
      nsSeparator: false,
      interpolation: { escapeValue: false },
    });

    answer = fleet({
      total: 2,
      connected: 2,
      byProvider: { aws: 2 },
      liveInstances: 1,
      apps: 0,
    });

    const { unmount } = render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getAllByTestId("cloud-fleet-summary-tile")).toHaveLength(4);
    });

    expect(
      screen.getAllByTestId("cloud-fleet-summary-tile-sublabel")[0],
    ).toHaveTextContent("noch keine gemeldet");

    unmount();

    answer = fleet({
      total: 2,
      connected: 2,
      byProvider: { aws: 2 },
      liveInstances: 1,
      apps: 2,
      runningApps: 2,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(
        screen.getAllByTestId("cloud-fleet-summary-tile-sublabel")[0],
      ).toHaveTextContent("alle laufen");
    });
  });

  /*
   * A Persian reader read the strip's numbers in Latin digits beside the
   * platforms' counts in their own: every number the strip draws is written
   * the reader's way, as translatePlural writes its counts.
   */
  test("writes every number in a Persian reader's digits", async () => {
    await i18next.use(initReactI18next).init({
      lng: "fa",
      fallbackLng: false,
      resources: { fa: { translation: persianLocale } },
      keySeparator: false,
      nsSeparator: false,
      interpolation: { escapeValue: false },
    });
    await i18next.changeLanguage("fa");

    answer = fleet({
      total: 6,
      connected: 6,
      byProvider: { aws: 2, gcp: 2, azure: 2 },
      liveInstances: 3,
      apps: 8,
      runningApps: 7,
      deploys: 5,
    });

    render(<CloudFleetSummary />);

    await waitFor(() => {
      expect(screen.getAllByTestId("cloud-fleet-summary-tile")).toHaveLength(4);
    });

    const values: Array<string> = screen
      .getAllByTestId("cloud-fleet-summary-tile")
      .map((tile: HTMLElement): string => {
        return tile.querySelector(".text-2xl")?.textContent || "";
      });

    expect(values).toEqual(["۸", "۶", "۵", "۳"]);

    const sublabels: Array<string> = screen
      .getAllByTestId("cloud-fleet-summary-tile-sublabel")
      .map((line: HTMLElement): string => {
        return line.textContent || "";
      });

    expect(sublabels[0]).toContain("۱");
    /*
     * The providers are set apart with a bullet, not a middle dot: Persian
     * writes its zero as a dot, and "AWS · ۲" read as "AWS ۰ ۲"
     * (InlineSeparator).
     */
    expect(sublabels[1]).toBe("۲ AWS \u{2022} ۲ Azure \u{2022} ۲ Google Cloud");
    expect(sublabels[2]).toContain("۲۴");
    expect(sublabels[3]).toContain("۱۵");
    // No Latin digit is left in any of them.
    for (const line of [...values, ...sublabels]) {
      expect(line).not.toMatch(LATIN_DIGIT);
    }
  });
});
