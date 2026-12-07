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
import * as React from "react";
import DeviceDiagnosticsCard from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceDiagnosticsCard";
import {
  DIAGNOSTIC_MAX_POLL_ATTEMPTS,
  DIAGNOSTIC_POLL_INTERVAL_IN_MS,
  LATEST_CHECK_WINDOW_IN_MINUTES,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceDiagnosticsViewModel";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiagnostic from "../../../Models/DatabaseModels/NetworkDeviceDiagnostic";
import Probe from "../../../Models/DatabaseModels/Probe";
import User from "../../../Models/DatabaseModels/User";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #12546: the device Overview's Connectivity card, from the side of
 * the person who opens a device to see whether it can be reached.
 *
 * Ping and Traceroute are in the card's header, where its actions are, so
 * they are in view as soon as the page opens. Beside the past hour of
 * round-trip time is the latest check: the newest ping or traceroute of the
 * past hour, the reader's own or a teammate's, read when the card opens -
 * so a check is not lost to the next page opened, a run still waiting for
 * its probe is picked up where it stands, and nobody runs one again just
 * to see what it found.
 *
 * The API is the card's `modelAPI` seam, as in DeviceDiagnostics.test.tsx:
 * the device read, the latest check's list read, the create and the poll
 * each go to a mock of their own. The chart is a stand-in: it reads metrics,
 * and DeviceLatencyTrend.test.tsx covers it.
 */

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceLatencyTrend",
  () => {
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    const mockReact: typeof React = require("react");

    return {
      __esModule: true,
      default: (props: { networkDeviceId: { toString: () => string } }) => {
        return mockReact.createElement(
          "div",
          { "data-testid": "latency-trend-stub" },
          `latency-trend:${props.networkDeviceId.toString()}`,
        );
      },
    };
  },
);

const DEVICE_ID: string = "11111111-1111-4111-8111-111111111111";
const DIAGNOSTIC_ID: string = "22222222-2222-4222-8222-222222222222";
const LATEST_ID: string = "55555555-5555-4555-8555-555555555555";
const PROBE_ID: string = "44444444-4444-4444-8444-444444444444";

// The page's clock: every "how long ago" below is counted from it.
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

const createMock: MockFunction = getJestMockFunction();
// Reads of one NetworkDeviceDiagnostic row: the poll loop.
const getItemMock: MockFunction = getJestMockFunction();
// Reads of the NetworkDevice: once, for the probe and the labels.
const getDeviceMock: MockFunction = getJestMockFunction();
// The latest check: one list read when the card opens.
const getListMock: MockFunction = getJestMockFunction();

interface GetItemRequest {
  modelType: unknown;
  id: ObjectID;
  select: Record<string, unknown>;
}

interface GetListRequest {
  modelType: unknown;
  query: Record<string, unknown>;
  limit: number;
  skip: number;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
}

const fakeModelAPI: typeof ModelAPI = {
  create: createMock,
  getItem: (request: GetItemRequest) => {
    return request.modelType === NetworkDevice
      ? getDeviceMock(request)
      : getItemMock(request);
  },
  getList: getListMock,
} as unknown as typeof ModelAPI;

type RowOverrides = {
  [Key in keyof NetworkDeviceDiagnostic]?:
    | NetworkDeviceDiagnostic[Key]
    | undefined;
};

// A row the poll reads back: the run pressed on the card.
function polledRow(overrides: RowOverrides = {}): NetworkDeviceDiagnostic {
  return Object.assign(
    new NetworkDeviceDiagnostic(),
    { _id: DIAGNOSTIC_ID, status: "Pending" },
    overrides,
  );
}

function secondsAgo(seconds: number): Date {
  return new Date(NOW.getTime() - seconds * 1000);
}

type LatestOptions = RowOverrides & {
  byName?: string | undefined;
};

// The newest ping or traceroute of the past hour, as the list read returns it.
function latestRow(options: LatestOptions = {}): NetworkDeviceDiagnostic {
  const { byName, ...overrides } = options;

  const row: NetworkDeviceDiagnostic = Object.assign(
    new NetworkDeviceDiagnostic(),
    {
      _id: LATEST_ID,
      diagnosticType: "Ping",
      status: "Completed",
      hostname: "10.0.0.1",
      createdAt: secondsAgo(185),
      completedAt: secondsAgo(180),
      pingResult: {
        isOnline: true,
        failureCause: "",
        pingResponse: {
          packetsSent: 5,
          packetsReceived: 5,
          packetLossPercent: 0,
          minRoundTripTimeInMs: 10.2,
          maxRoundTripTimeInMs: 20.1,
          avgRoundTripTimeInMs: 12.44,
          jitterInMs: 1.2,
        },
      },
    },
    overrides,
  );

  if (byName) {
    row.createdByUser = Object.assign(new User(), {
      name: new Name(byName),
    });
  }

  return row;
}

function listOf(rows: Array<NetworkDeviceDiagnostic>): Record<string, unknown> {
  return { data: rows, count: rows.length, skip: 0, limit: 1 };
}

type DeviceOptions = {
  probeName?: string | undefined;
  hasProbe?: boolean | undefined;
  monitoringMethod?: string | undefined;
};

function device(options: DeviceOptions = {}): NetworkDevice {
  const probe: Probe | undefined =
    options.probeName !== undefined
      ? Object.assign(new Probe(), { name: options.probeName })
      : undefined;

  return Object.assign(new NetworkDevice(), {
    _id: DEVICE_ID,
    hostname: "10.0.0.1",
    probeId: options.hasProbe === false ? undefined : new ObjectID(PROBE_ID),
    probe,
    monitoringMethod: options.monitoringMethod,
  });
}

// Lets the reads (resolved promises) land before anything is asserted.
async function flush(): Promise<void> {
  await act(async () => {});
}

async function renderCard(canRunDiagnostics: boolean = true): Promise<void> {
  render(
    <DeviceDiagnosticsCard
      modelId={new ObjectID(DEVICE_ID)}
      canRunDiagnostics={canRunDiagnostics}
      modelAPI={fakeModelAPI}
    />,
  );

  await flush();
}

async function click(testId: string): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId(testId));
  });
}

async function tick(): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(DIAGNOSTIC_POLL_INTERVAL_IN_MS);
  });
}

function latestCheck(): HTMLElement {
  return screen.getByTestId("network-device-latest-check");
}

function headerActions(): HTMLElement {
  return screen.getByTestId("card-header-actions");
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  createMock.mockReset();
  getItemMock.mockReset();
  getDeviceMock.mockReset();
  getListMock.mockReset();
  createMock.mockResolvedValue({ data: polledRow() });
  getItemMock.mockResolvedValue(polledRow());
  getDeviceMock.mockResolvedValue(device({ probeName: "Rack 3" }));
  getListMock.mockResolvedValue(listOf([]));
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("the card's shape", () => {
  test("is called Connectivity, with Ping and Traceroute in its header", async () => {
    await renderCard();

    expect(screen.getByTestId("card-details-heading")).toHaveTextContent(
      "Connectivity",
    );
    expect(screen.getByTestId("card-description")).toHaveTextContent(
      "Ping or traceroute this device from its probe, and see its recent round-trip time.",
    );

    const actions: HTMLElement = headerActions();

    expect(
      within(actions).getByTestId("network-device-diagnostic-ping"),
    ).toHaveTextContent("Ping");
    expect(
      within(actions).getByTestId("network-device-diagnostic-traceroute"),
    ).toHaveTextContent("Traceroute");
    expect(
      within(actions).getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();
  });

  /*
   * The chart and the latest check side by side once the card is wide
   * enough for a ping's rows beside the chart - measured on the card, not
   * the window, since the side menu takes its share - and stacked below
   * that, the chart first.
   */
  test("puts the round-trip chart and the latest check side by side in a wide card", async () => {
    await renderCard();

    const body: HTMLElement = screen.getByTestId(
      "network-device-diagnostics-card",
    );

    expect(body.className).toContain("[container-type:inline-size]");

    const trend: HTMLElement = screen.getByTestId("latency-trend-stub");
    const check: HTMLElement = latestCheck();
    const grid: HTMLElement = check.parentElement as HTMLElement;

    expect(grid.className).toContain("grid-cols-1");
    expect(grid.className).toContain(
      "[@container(min-width:48rem)]:grid-cols-2",
    );
    expect(grid.contains(trend)).toBe(true);
    // The chart first: it is what a phone shows on top.
    expect(
      trend.compareDocumentPosition(check) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(trend).toHaveTextContent(`latency-trend:${DEVICE_ID}`);
    expect(
      within(check).getByRole("heading", { name: "Latest check" }),
    ).toBeInTheDocument();
  });

  test("ends with the way to the device's SNMP walk", async () => {
    await renderCard();

    const walk: HTMLElement = screen.getByTestId(
      "network-device-snmp-walk-link",
    );

    expect(walk).toHaveTextContent(
      "See every OID this device answers with an SNMP walk.",
    );
    expect(within(walk).getByText("SNMP walk").closest("a")).toHaveAttribute(
      "href",
      expect.stringContaining(`${DEVICE_ID}/snmp-walk`),
    );
  });
});

describe("what the card reads when it opens", () => {
  test("the device once, and the newest ping or traceroute of the past hour - and runs nothing", async () => {
    await renderCard();

    expect(getDeviceMock).toHaveBeenCalledTimes(1);
    expect((getDeviceMock.mock.calls[0]![0] as GetItemRequest).select).toEqual({
      hostname: true,
      probeId: true,
      probe: { name: true },
      monitoringMethod: true,
    });

    expect(getListMock).toHaveBeenCalledTimes(1);

    const request: GetListRequest = getListMock.mock
      .calls[0]![0] as GetListRequest;

    expect(request.modelType).toBe(NetworkDeviceDiagnostic);
    expect(request.limit).toBe(1);
    expect(request.skip).toBe(0);
    expect(request.sort).toEqual({ createdAt: SortOrder.Descending });

    expect((request.query["networkDeviceId"] as ObjectID).toString()).toBe(
      DEVICE_ID,
    );

    // Ping and Traceroute: an SNMP walk is a list of OIDs, not a check.
    const types: Includes = request.query["diagnosticType"] as Includes;
    expect(types).toBeInstanceOf(Includes);
    expect(types.values).toEqual(["Ping", "Traceroute"]);

    // The hour the chart beside it covers, counted from the page's clock.
    const since: GreaterThanOrEqual<Date> = request.query[
      "createdAt"
    ] as GreaterThanOrEqual<Date>;
    expect(since).toBeInstanceOf(GreaterThanOrEqual);
    expect(since.value).toEqual(
      new Date(NOW.getTime() - LATEST_CHECK_WINDOW_IN_MINUTES * 60 * 1000),
    );

    // The result, and what the line over it says: when, and who ran it.
    expect(request.select).toEqual({
      status: true,
      statusMessage: true,
      pingResult: true,
      traceRouteResult: true,
      hostname: true,
      completedAt: true,
      diagnosticType: true,
      createdAt: true,
      createdByUser: { name: true },
    });

    expect(createMock).not.toHaveBeenCalled();
    expect(getItemMock).not.toHaveBeenCalled();
  });

  test("draws the latest check's skeleton until both reads have answered", async () => {
    getListMock.mockReturnValue(
      new Promise<unknown>(() => {
        // Never settles: the list read is still in flight.
      }),
    );

    await renderCard();

    expect(
      within(latestCheck()).getByTestId("detail-skeleton"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("network-device-latest-check-none"),
    ).not.toBeInTheDocument();
    // The chart is not held back by it.
    expect(screen.getByTestId("latency-trend-stub")).toBeInTheDocument();
  });
});

describe("the latest check, when there has been one this hour", () => {
  test("a teammate's ping: what it found, when, and who ran it", async () => {
    getListMock.mockResolvedValue(listOf([latestRow({ byName: "Jane Doe" })]));

    await renderCard();

    const check: HTMLElement = latestCheck();

    expect(
      within(check).getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Ping · 3 minutes ago · Run by Jane Doe");

    const result: HTMLElement = within(check).getByTestId(
      "network-device-diagnostic-result",
    );

    expect(result).toHaveTextContent("Reachable");
    expect(result).toHaveTextContent("Average RTT");
    expect(result).toHaveTextContent("12.4 ms");
    expect(result).toHaveTextContent("10.2 ms / 20.1 ms");
    expect(result).toHaveTextContent("0% (5/5 received)");
    expect(result).toHaveTextContent("10.0.0.1");

    // A settled check is not polled, and the buttons are free.
    expect(
      screen.getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();
    await tick();
    expect(getItemMock).not.toHaveBeenCalled();
  });

  test("a check whose runner the read could not name says only what and when", async () => {
    getListMock.mockResolvedValue(listOf([latestRow()]));

    await renderCard();

    const facts: HTMLElement = screen.getByTestId(
      "network-device-latest-check-facts",
    );

    expect(facts).toHaveTextContent("Ping · 3 minutes ago");
    expect(facts).not.toHaveTextContent("Run by");
  });

  test("a traceroute draws its hops", async () => {
    getListMock.mockResolvedValue(
      listOf([
        latestRow({
          diagnosticType: "Traceroute",
          pingResult: undefined,
          traceRouteResult: {
            timestamp: new Date("2026-12-03T11:57:00Z"),
            traceRoute: {
              destinationAddress: "10.0.0.1",
              destinationHostName: undefined,
              isComplete: true,
              totalHops: 2,
              failedHop: undefined,
              failureMessage: undefined,
              hops: [
                {
                  hopNumber: 1,
                  address: undefined,
                  hostName: undefined,
                  roundTripTimeInMS: undefined,
                  isTimeout: true,
                },
                {
                  hopNumber: 2,
                  address: "10.0.0.1",
                  hostName: "core",
                  roundTripTimeInMS: 4,
                  isTimeout: false,
                },
              ],
            },
          },
        }),
      ]),
    );

    await renderCard();

    expect(
      screen.getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Traceroute · 3 minutes ago");

    const result: HTMLElement = screen.getByTestId(
      "network-device-diagnostic-result",
    );

    expect(result).toHaveTextContent("Reached the destination in 2 hops");
    expect(within(result).getByText("* * *")).toBeInTheDocument();
    expect(within(result).getByText("core (10.0.0.1)")).toBeInTheDocument();
  });

  test("a check the probe could not run says why", async () => {
    getListMock.mockResolvedValue(
      listOf([
        latestRow({
          status: "Failed",
          pingResult: undefined,
          statusMessage: "ICMP is not usable on this probe.",
        }),
      ]),
    );

    await renderCard();

    expect(
      screen.getByTestId("network-device-diagnostic-result"),
    ).toHaveTextContent("ICMP is not usable on this probe.");
  });

  /*
   * Someone pressed Ping half a minute ago and the probe has not answered
   * yet: the card waits with them, rather than showing nothing or offering
   * a second run that would race the first.
   */
  test("a run still waiting for its probe is picked up where it stands", async () => {
    getListMock.mockResolvedValue(
      listOf([
        latestRow({
          status: "In Progress",
          createdAt: secondsAgo(30),
          completedAt: undefined,
          pingResult: undefined,
          byName: "Jane Doe",
        }),
      ]),
    );
    getItemMock.mockResolvedValue(
      polledRow({
        _id: LATEST_ID,
        status: "Completed",
        hostname: "10.0.0.1",
        completedAt: NOW,
        pingResult: { isOnline: true, failureCause: "" },
      } as RowOverrides),
    );

    await renderCard();

    const check: HTMLElement = latestCheck();

    expect(
      within(check).getByTestId("network-device-diagnostic-running"),
    ).toHaveTextContent("Waiting for the probe…");
    expect(
      within(check).getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Ping · a few seconds ago · Run by Jane Doe");
    expect(check).toHaveAttribute("aria-busy", "true");
    expect(screen.getByTestId("network-device-diagnostic-ping")).toBeDisabled();
    expect(
      screen.getByTestId("network-device-diagnostic-traceroute"),
    ).toBeDisabled();

    await tick();

    // The row it found is the one polled - nothing new is created.
    expect(getItemMock).toHaveBeenCalledTimes(1);
    expect(
      (getItemMock.mock.calls[0]![0] as GetItemRequest).id.toString(),
    ).toBe(LATEST_ID);
    expect(createMock).not.toHaveBeenCalled();

    expect(
      within(check).getByTestId("network-device-diagnostic-result"),
    ).toHaveTextContent("Reachable");
    expect(
      screen.queryByTestId("network-device-diagnostic-running"),
    ).not.toBeInTheDocument();
    expect(check).toHaveAttribute("aria-busy", "false");
    expect(
      screen.getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();
  });

  /*
   * The two minutes count from when the run was asked for, not from when
   * the card opened: a run asked for ninety seconds ago has ten reads left,
   * as it would have had on the page it was pressed on.
   */
  test("a run picked up mid-wait gives up two minutes after it was asked for", async () => {
    const age: number = 90;
    getListMock.mockResolvedValue(
      listOf([
        latestRow({
          status: "Pending",
          createdAt: secondsAgo(age),
          completedAt: undefined,
          pingResult: undefined,
        }),
      ]),
    );
    getItemMock.mockResolvedValue(
      polledRow({ _id: LATEST_ID } as RowOverrides),
    );
    getDeviceMock.mockResolvedValue(device({ probeName: "Rack 3" }));

    await renderCard();

    const readsLeft: number =
      DIAGNOSTIC_MAX_POLL_ATTEMPTS -
      Math.floor((age * 1000) / DIAGNOSTIC_POLL_INTERVAL_IN_MS);

    for (let read: number = 0; read < readsLeft - 1; read++) {
      await tick();
    }

    expect(
      screen.getByTestId("network-device-diagnostic-running"),
    ).toBeInTheDocument();

    await tick();

    expect(getItemMock).toHaveBeenCalledTimes(readsLeft);
    expect(
      screen.getByTestId("network-device-diagnostic-result"),
    ).toHaveTextContent(
      'The probe "Rack 3" did not report a ping result within two minutes.',
    );
    expect(
      screen.getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();

    await tick();
    expect(getItemMock).toHaveBeenCalledTimes(readsLeft);
  });

  test("a run whose two minutes are long gone reads as timed out, without a read", async () => {
    getListMock.mockResolvedValue(
      listOf([
        latestRow({
          diagnosticType: "Traceroute",
          status: "Pending",
          createdAt: secondsAgo(600),
          completedAt: undefined,
          pingResult: undefined,
        }),
      ]),
    );

    await renderCard();

    expect(
      screen.getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Traceroute · 10 minutes ago");
    expect(
      screen.getByTestId("network-device-diagnostic-result"),
    ).toHaveTextContent(
      'The probe "Rack 3" did not report a traceroute result within two minutes.',
    );
    expect(
      screen.getByTestId("network-device-diagnostic-traceroute"),
    ).not.toBeDisabled();

    await tick();
    expect(getItemMock).not.toHaveBeenCalled();
  });

  test("an SNMP walk the server returns anyway is not shown as a check", async () => {
    getListMock.mockResolvedValue(
      listOf([
        latestRow({ diagnosticType: "SNMP Walk", pingResult: undefined }),
      ]),
    );

    await renderCard();

    expect(
      screen.queryByTestId("network-device-diagnostic-result"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-latest-check-none"),
    ).toBeInTheDocument();
  });
});

describe("the latest check, when there has been none this hour", () => {
  test("says so, and where Ping and Traceroute run from and to", async () => {
    await renderCard();

    const none: HTMLElement = screen.getByTestId(
      "network-device-latest-check-none",
    );

    expect(none).toHaveTextContent("No ping or traceroute in the past hour.");
    expect(none).toHaveTextContent(
      'Ping and Traceroute run from the probe "Rack 3" to 10.0.0.1.',
    );
  });

  test("a probe the read could not name is 'this device's probe'", async () => {
    getDeviceMock.mockResolvedValue(device());

    await renderCard();

    expect(
      screen.getByTestId("network-device-latest-check-none"),
    ).toHaveTextContent(
      "Ping and Traceroute run from this device's probe to 10.0.0.1.",
    );
  });

  /*
   * The latest check is what was found, not what may be done: a list read
   * that failed costs the line, never the buttons.
   */
  test("a list read that fails is quiet, and the buttons stay", async () => {
    getListMock.mockRejectedValue(new Error("Network unreachable."));

    await renderCard();

    expect(
      screen.getByTestId("network-device-latest-check-none"),
    ).toBeInTheDocument();
    expect(screen.queryByText("Network unreachable.")).not.toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();
  });
});

describe("pressing Ping on the card", () => {
  test("runs one, waits for the probe, and shows it as the latest check", async () => {
    getItemMock
      .mockResolvedValueOnce(polledRow({ status: "In Progress" }))
      .mockResolvedValueOnce(
        polledRow({
          status: "Completed",
          hostname: "10.0.0.1",
          completedAt: new Date(NOW.getTime() + 6000),
          pingResult: {
            isOnline: true,
            failureCause: "",
            pingResponse: {
              packetsSent: 5,
              packetsReceived: 4,
              packetLossPercent: 20,
              avgRoundTripTimeInMs: 31,
            },
          },
        }),
      );

    await renderCard();
    await click("network-device-diagnostic-ping");

    expect(createMock).toHaveBeenCalledTimes(1);

    const request: { model: NetworkDeviceDiagnostic; modelType: unknown } =
      createMock.mock.calls[0]![0];

    expect(request.modelType).toBe(NetworkDeviceDiagnostic);
    expect(request.model.networkDeviceId?.toString()).toBe(DEVICE_ID);
    expect(request.model.diagnosticType).toBe("Ping");

    // Both quiet; the one pressed turns into its spinner.
    expect(screen.getByTestId("network-device-diagnostic-ping")).toBeDisabled();
    expect(
      screen.getByTestId("network-device-diagnostic-traceroute"),
    ).toBeDisabled();
    expect(
      screen.queryByTestId("network-device-latest-check-none"),
    ).not.toBeInTheDocument();
    expect(
      within(latestCheck()).getByTestId("network-device-diagnostic-running"),
    ).toBeInTheDocument();

    // The reader's own run names nobody.
    const facts: HTMLElement = screen.getByTestId(
      "network-device-latest-check-facts",
    );
    expect(facts).toHaveTextContent("Ping · a few seconds ago");
    expect(facts).not.toHaveTextContent("Run by");

    await tick();
    await tick();

    const result: HTMLElement = within(latestCheck()).getByTestId(
      "network-device-diagnostic-result",
    );

    expect(result).toHaveTextContent("Reachable with packet loss");
    expect(result).toHaveTextContent("20% (4/5 received)");
    expect(result).toHaveAttribute("aria-live", "polite");
    expect(
      screen.getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();
    expect(
      screen.getByTestId("network-device-diagnostic-traceroute"),
    ).not.toBeDisabled();
  });

  test("Traceroute replaces the latest check with its own run", async () => {
    getListMock.mockResolvedValue(listOf([latestRow({ byName: "Jane Doe" })]));

    await renderCard();
    await click("network-device-diagnostic-traceroute");

    expect(
      (createMock.mock.calls[0]![0] as { model: NetworkDeviceDiagnostic }).model
        .diagnosticType,
    ).toBe("Traceroute");
    expect(
      screen.getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Traceroute · a few seconds ago");
    expect(
      screen.queryByTestId("network-device-diagnostic-result"),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Run by Jane Doe")).not.toBeInTheDocument();
  });

  /*
   * A run pressed before the latest check's read came back is newer than
   * anything that read can find: its answer must not paint over the run.
   */
  test("a latest check that answers after a run was pressed is dropped", async () => {
    type ResolveList = (value: unknown) => void;
    let resolveList: ResolveList | null = null;

    getListMock.mockReturnValue(
      new Promise<unknown>((resolve: ResolveList) => {
        resolveList = resolve;
      }),
    );

    await renderCard();
    await click("network-device-diagnostic-ping");

    await act(async () => {
      resolveList!(listOf([latestRow({ byName: "Jane Doe" })]));
    });

    expect(screen.queryByText("Run by Jane Doe")).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("network-device-diagnostic-result"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-diagnostic-running"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Ping · a few seconds ago");
  });

  test("a run the API refuses says why, and frees the buttons", async () => {
    createMock.mockRejectedValue(
      new Error("This device is archived. Restore it to run diagnostics."),
    );

    await renderCard();
    await click("network-device-diagnostic-ping");

    expect(
      within(latestCheck()).getByTestId("network-device-diagnostic-result"),
    ).toHaveTextContent(
      "This device is archived. Restore it to run diagnostics.",
    );
    expect(
      screen.getByTestId("network-device-diagnostic-ping"),
    ).not.toBeDisabled();
    expect(getItemMock).not.toHaveBeenCalled();
  });

  test("closing the page mid-run stops polling", async () => {
    const { unmount } = render(
      <DeviceDiagnosticsCard
        modelId={new ObjectID(DEVICE_ID)}
        canRunDiagnostics={true}
        modelAPI={fakeModelAPI}
      />,
    );

    await flush();
    await click("network-device-diagnostic-ping");
    await tick();
    expect(getItemMock).toHaveBeenCalledTimes(1);

    unmount();

    await tick();
    await tick();
    expect(getItemMock).toHaveBeenCalledTimes(1);
  });
});

describe("for a reader who may not run one", () => {
  /*
   * Hidden, not disabled: the permission snapshot is still in flight on
   * every first paint, and a disabled button would accuse a permitted
   * person of lacking it. What the device's checks found is theirs to read.
   */
  test("no buttons, and a teammate's check is still shown", async () => {
    getListMock.mockResolvedValue(listOf([latestRow({ byName: "Jane Doe" })]));

    await renderCard(false);

    expect(
      screen.queryByTestId("network-device-diagnostic-ping"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("network-device-diagnostic-traceroute"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-latest-check-facts"),
    ).toHaveTextContent("Ping · 3 minutes ago · Run by Jane Doe");
    expect(
      screen.getByTestId("network-device-diagnostic-result"),
    ).toHaveTextContent("Reachable");
    expect(screen.getByTestId("latency-trend-stub")).toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-snmp-walk-link"),
    ).toBeInTheDocument();
  });

  test("with none this hour, says so without telling them how to run one", async () => {
    await renderCard(false);

    const none: HTMLElement = screen.getByTestId(
      "network-device-latest-check-none",
    );

    expect(none).toHaveTextContent("No ping or traceroute in the past hour.");
    expect(none).not.toHaveTextContent("Ping and Traceroute run from");
  });

  test("a device with no probe is not a note about assigning one", async () => {
    getDeviceMock.mockResolvedValue(device({ hasProbe: false }));

    await renderCard(false);

    expect(
      screen.queryByTestId("network-device-diagnostics-no-probe"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("network-device-latest-check-none"),
    ).toHaveTextContent("No ping or traceroute in the past hour.");
  });
});

describe("a device the card cannot run a check on", () => {
  test("no probe: the note and the way to Settings, and no buttons", async () => {
    getDeviceMock.mockResolvedValue(device({ hasProbe: false }));

    await renderCard();

    const note: HTMLElement = within(latestCheck()).getByTestId(
      "network-device-diagnostics-no-probe",
    );

    expect(note).toHaveTextContent(
      "This device has no probe assigned, so there is nothing to ping or trace it from.",
    );
    expect(
      within(note).getByText("Assign a probe in Settings").closest("a"),
    ).toHaveAttribute("href", expect.stringContaining(`${DEVICE_ID}/settings`));
    expect(
      screen.queryByTestId("network-device-diagnostic-ping"),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("card-header-actions")).not.toBeInTheDocument();
  });

  test("a bound monitor's device with no probe: switch it to Probe monitoring", async () => {
    getDeviceMock.mockResolvedValue(
      device({ hasProbe: false, monitoringMethod: "Monitor" }),
    );

    await renderCard();

    const note: HTMLElement = screen.getByTestId(
      "network-device-diagnostics-no-probe",
    );

    expect(note).toHaveTextContent(
      "This device is checked by its bound monitor and has no probe, so there is nothing to ping or trace it from.",
    );
    expect(
      within(note).getByText("Switch to Probe monitoring in Settings"),
    ).toBeInTheDocument();
  });

  test("a device that cannot be read: the API's reason, the chart, and no buttons", async () => {
    getDeviceMock.mockRejectedValue(new Error("Network Device not found."));

    await renderCard();

    expect(
      within(latestCheck()).getByTestId("network-device-diagnostics-error"),
    ).toHaveTextContent("Network Device not found.");
    expect(
      screen.queryByTestId("network-device-diagnostic-ping"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("latency-trend-stub")).toBeInTheDocument();
  });

  test("buttons wait for the device's read before they are offered", async () => {
    getDeviceMock.mockReturnValue(
      new Promise<NetworkDevice>(() => {
        // Never settles: the device read is still in flight.
      }),
    );

    await renderCard();

    expect(
      screen.queryByTestId("network-device-diagnostic-ping"),
    ).not.toBeInTheDocument();
    expect(
      within(latestCheck()).getByTestId("detail-skeleton"),
    ).toBeInTheDocument();
  });
});
