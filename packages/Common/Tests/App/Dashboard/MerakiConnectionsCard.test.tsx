/** @timezone UTC */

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
import { chooseDropdownOption } from "../../DropdownPicks";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * The project's Meraki connections at the foot of the network's Traffic
 * page (issue #5140), drawn for real: each with a status pill in the words
 * Cloud Connect's list uses (Working, Not working, Off ...), the sentence
 * the line over its traffic says, how often it reads and what its last read
 * covered, and what it could not do - amber for what to act on, grey for
 * what OneUptime handles by itself.
 *
 * Each row has ONE button, the next thing to do: Read now, Turn on for a
 * connection that is off, Update API key for one whose key Meraki refused
 * (the edit dialog opens on the key and tests a new one before it is
 * saved). Read now says it is reading until the read ends, then the list
 * and the page refresh by themselves - and so does a connection saved or
 * turned back on. A reader who may not change connections sees no buttons,
 * and why. A project without a connection gets nothing - or, on a page
 * that shows its flows, one line offering Meraki. The network is replaced.
 *
 * And Add devices: how many of the organization's devices are not network
 * devices here, with Add devices beside them for who may; an ask followed
 * while it runs, every few seconds, and for a day after what it added and
 * what it could not, with why.
 *
 * A read or an ask is followed only while the tab is shown (#12692):
 * nothing while it is hidden, once on coming back, and never a look on top
 * of one still running. A read is still let go seven minutes after it
 * started, by the clock.
 */

const NOW: Date = new Date("2026-10-24T12:00:00.000Z");
const FIRST_ID: string = "11111111-1111-4111-8111-111111111111";
const SECOND_ID: string = "22222222-2222-4222-8222-222222222222";
const THIRD_ID: string = "33333333-3333-4333-8333-333333333333";
const FOURTH_ID: string = "44444444-4444-4444-8444-444444444444";
const NEW_KEY: string = "fedcba9876543210fedcba9876543210fedcba98";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();
const apiPostMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      deleteItem: (...args: Array<unknown>): unknown => {
        return deleteItemMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return { tenantid: "10000000-0000-4000-8000-000000000001" };
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): unknown => {
        return apiPostMock(...args);
      },
      getFriendlyMessage: (error: Error): string => {
        return error.message;
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: async (): Promise<Array<unknown>> => {
        return [];
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("10000000-0000-4000-8000-000000000001");
      },
    },
  };
});

import MerakiConnectionsCard, {
  READ_NOW_POLL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkTraffic/Meraki/MerakiConnectionsCard";
import NetworkControllerConnection from "../../../Models/DatabaseModels/NetworkControllerConnection";
import { JSONObject } from "../../../Types/JSON";
import {
  NetworkControllerDeviceAddState,
  NetworkControllerDeviceAddStatus,
  NETWORK_CONTROLLER_DEVICE_ADD_QUEUED_STALE_MS,
  NETWORK_CONTROLLER_DEVICE_ADD_STALE_MS,
  buildQueuedNetworkControllerDeviceAddState,
  toNetworkControllerDeviceAddStateJson,
} from "../../../Types/NetworkController/NetworkControllerDeviceAdd";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import { PAGE_ANCHOR_LANDED_ATTRIBUTE } from "../../../UI/Utils/PageAnchor";
import {
  TWIN_MARKS_NOTE_TEST_ID,
  TWIN_MARK_CREATED_TEST_ID,
  TWIN_MARK_PILL_TEST_ID,
} from "../../../UI/Components/ModelTable/TwinMarkWords";
import UniqueNamesApi from "../../../UI/Utils/UniqueNamesApi";

function connection(
  id: string,
  overrides: Record<string, unknown> = {},
): NetworkControllerConnection {
  const value: NetworkControllerConnection = new NetworkControllerConnection();
  value.id = new ObjectID(id);
  value.name = "Acme Retail";
  value.provider = "meraki" as never;
  value.isEnabled = true;
  value.config = {
    region: "global",
    organizationId: "549236",
    organizationName: "Acme Retail",
    readIntervalInMinutes: 5,
  };
  value.createdAt = new Date("2026-10-20T00:00:00.000Z");
  value.lastPulledAt = new Date("2026-10-24T11:58:00.000Z");
  value.lastSuccessfulPullAt = new Date("2026-10-24T11:58:00.000Z");
  value.lastPullResult = {
    status: "success",
    organizationName: "Acme Retail",
    networkCount: 312,
    applianceCount: 287,
    requestCount: 245,
    warnings: [],
  };
  Object.assign(value, overrides);
  return value;
}

// A connection whose key Meraki refused on its last read.
function refusedKey(id: string): NetworkControllerConnection {
  return connection(id, {
    name: "Acme Campus",
    lastPulledAt: new Date("2026-10-24T11:58:00.000Z"),
    lastSuccessfulPullAt: new Date("2026-10-24T10:00:00.000Z"),
    lastError:
      "Meraki answered the organization with HTTP 401: Invalid API key",
    lastPullResult: {
      status: "failed",
      organizationName: "Acme Campus",
      networkCount: 12,
      applianceCount: 12,
      requestCount: 0,
      failureKind: "authentication",
      warnings: [],
    },
  });
}

let connections: Array<NetworkControllerConnection>;
let onChanged: MockFunction;
let onConnect: MockFunction;
// What PermissionGate answers, by operation; and the options it was asked with.
let gates: Record<ModelAction, PermissionGateResult>;
let gateOptions: Array<PermissionGateOptions | undefined>;
// What each gate was asked about: the connection, or a network device.
let gateModels: Array<unknown>;

const LOCKED: string =
  "You do not have permission to update this Meraki connection. You need one of these permissions: Project Owner, Project Admin.";

async function flush(): Promise<void> {
  for (let i: number = 0; i < 6; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function renderCard(
  options: { offerWhenEmpty?: boolean } = {},
): Promise<void> {
  render(
    <MerakiConnectionsCard
      refreshKey={0}
      offerWhenEmpty={options.offerWhenEmpty}
      onChanged={onChanged}
      onConnect={onConnect}
    />,
  );
  await flush();
}

function rows(): Array<HTMLElement> {
  return screen.getAllByTestId("meraki-connection");
}

async function openMenu(row: HTMLElement, item: string): Promise<void> {
  fireEvent.click(within(row).getByTestId("meraki-connection-more"));
  await flush();
  fireEvent.click(screen.getByText(item));
  await flush();
}

// The read the page now watches ends: the connection's lastPulledAt moves on.
async function endRead(id: string = FIRST_ID): Promise<void> {
  getItemMock.mockImplementation(async () => {
    return connection(id, {
      lastPulledAt: new Date("2026-10-24T12:00:30.000Z"),
    });
  });
  await act(async () => {
    jest.advanceTimersByTime(READ_NOW_POLL_MS);
  });
  await flush();
}

function testBodies(): Array<JSONObject> {
  return apiPostMock.mock.calls
    .filter((call: Array<unknown>) => {
      return String((call[0] as { url: unknown }).url).endsWith("/test");
    })
    .map((call: Array<unknown>) => {
      return (call[0] as { data: JSONObject }).data;
    });
}

beforeEach(() => {
  jest.useFakeTimers({ doNotFake: ["nextTick", "setImmediate"] });
  jest.setSystemTime(NOW);
  tickOnTheInterval();
  connections = [connection(FIRST_ID)];
  getListMock.mockReset();
  getListMock.mockImplementation(async () => {
    return {
      data: connections,
      count: connections.length,
      skip: 0,
      limit: 100,
    };
  });
  getItemMock.mockReset();
  updateByIdMock.mockReset();
  updateByIdMock.mockImplementation(async () => {
    return {};
  });
  deleteItemMock.mockReset();
  deleteItemMock.mockImplementation(async () => {
    return {};
  });
  apiPostMock.mockReset();
  apiPostMock.mockImplementation(async () => {
    return { data: { queued: true } };
  });
  onChanged = getJestMockFunction();
  onConnect = getJestMockFunction();
  gates = {
    [ModelAction.Create]: { isAllowed: true },
    [ModelAction.Read]: { isAllowed: true },
    [ModelAction.Update]: { isAllowed: true },
    [ModelAction.Delete]: { isAllowed: true },
  };
  gateOptions = [];
  gateModels = [];
  getJestSpyOn(PermissionGate, "check").mockImplementation(((
    model: unknown,
    action: ModelAction,
    options?: PermissionGateOptions,
  ): PermissionGateResult => {
    gateOptions.push(options);
    gateModels.push(model);
    return gates[action];
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
  resetTabVisibility();
});

describe("the list", () => {
  test("no connection: nothing at all", async () => {
    connections = [];
    await renderCard();

    expect(screen.queryByTestId("meraki-connections")).toBeNull();
    expect(screen.queryByTestId("meraki-offer")).toBeNull();
  });

  test("the project's connections, read as its own, oldest first", async () => {
    await renderCard();

    const request: {
      query: JSONObject;
      select: JSONObject;
      limit: number;
    } = getListMock.mock.calls[0]![0] as never;
    expect(String(request.query["projectId"])).toBe(
      "10000000-0000-4000-8000-000000000001",
    );
    // Never the key: it is not selected, and the server would not return it.
    expect(request.select["secrets"]).toBeUndefined();
    expect(request.limit).toBe(100);
  });

  test("a connection that works: Working, when it read, how often and what it covered - nothing said twice", async () => {
    await renderCard();

    const row: HTMLElement = rows()[0]!;
    expect(row).toHaveAttribute("data-status", "healthy");
    expect(
      within(row).getByTestId("meraki-connection-status"),
    ).toHaveTextContent(/^Working$/);
    // Named after its organization, on the global dashboard: no line for either.
    expect(within(row).queryByTestId("meraki-connection-organization")).toBe(
      null,
    );
    expect(
      within(row).getByTestId("meraki-connection-sentence"),
    ).toHaveTextContent(/^Read 2 minutes ago\.$/);
    expect(
      within(row).getByTestId("meraki-connection-covered"),
    ).toHaveTextContent(
      /^Every 5 minutes · 312 networks · 287 appliances · 245 API calls a read$/,
    );
    expect(within(row).queryByTestId("meraki-connection-error")).toBeNull();
    // Its one button reads it now.
    expect(
      within(row).getByTestId("meraki-connection-read-now"),
    ).toHaveTextContent("Read now");
    expect(within(row).queryByTestId("meraki-connection-turn-on")).toBeNull();
    expect(
      within(row).queryByTestId("meraki-connection-update-key"),
    ).toBeNull();
  });

  test("a read that listed its devices counts them, and says how many network devices here it fills in the details of", async () => {
    connections = [
      connection(FIRST_ID, {
        lastPullResult: {
          status: "success",
          organizationName: "Acme Retail",
          networkCount: 312,
          applianceCount: 287,
          deviceCount: 1204,
          describedDeviceCount: 212,
          requestCount: 245,
          warnings: [],
        },
      }),
    ];

    await renderCard();

    const row: HTMLElement = rows()[0]!;
    expect(
      within(row).getByTestId("meraki-connection-covered"),
    ).toHaveTextContent(
      /^Every 5 minutes · 312 networks · 1,204 devices · 287 appliances · 245 API calls a read$/,
    );

    const notes: Array<HTMLElement> = within(row).getAllByTestId(
      "meraki-connection-note",
    );
    expect(
      notes.map((note: HTMLElement) => {
        return note.textContent;
      }),
    ).toContain(
      "Fills in the model, serial number and firmware of 212 network devices.",
    );
  });

  test("what a read did for the map is said, and what is missing is the one to act on (#5379)", async () => {
    connections = [
      connection(FIRST_ID, {
        lastPullResult: {
          status: "success",
          organizationName: "Acme Retail",
          networkCount: 312,
          applianceCount: 287,
          placedClientCount: 4812,
          linkedDeviceCount: 900,
          unplacedDeviceCount: 3,
          requestCount: 245,
          warnings: [],
        },
      }),
    ];

    await renderCard();

    const notes: Array<string | null> = within(rows()[0]!)
      .getAllByTestId("meraki-connection-note")
      .map((note: HTMLElement) => {
        return note.textContent;
      });

    expect(notes).toEqual(
      expect.arrayContaining([
        "Puts 4,812 clients on their switch ports on the map.",
        "Draws the links of 900 network devices on the map.",
        "3 Meraki devices with wired clients are not network devices here, so their clients are not on the map. Add them to place them.",
      ]),
    );
  });

  test("one of each is said in the singular; a summary from before says nothing", async () => {
    connections = [
      connection(FIRST_ID, {
        lastPullResult: {
          status: "success",
          organizationName: "Acme Retail",
          networkCount: 1,
          applianceCount: 1,
          placedClientCount: 1,
          linkedDeviceCount: 1,
          unplacedDeviceCount: 1,
          requestCount: 5,
          warnings: [],
        },
      }),
      connection(SECOND_ID, {
        lastPullResult: {
          status: "success",
          organizationName: "Older",
          networkCount: 1,
          applianceCount: 1,
          requestCount: 5,
          warnings: [],
        },
      }),
    ];

    await renderCard();

    const notes: Array<string | null> = within(rows()[0]!)
      .getAllByTestId("meraki-connection-note")
      .map((note: HTMLElement) => {
        return note.textContent;
      });

    expect(notes).toEqual(
      expect.arrayContaining([
        "Puts 1 client on its switch port on the map.",
        "Draws the links of 1 network device on the map.",
        "1 Meraki device with wired clients is not a network device here, so its clients are not on the map. Add it to place them.",
      ]),
    );
    expect(
      within(rows()[1]!).queryByTestId("meraki-connection-note"),
    ).toBeNull();
  });

  test("one such device is said in the singular; none is not said at all", async () => {
    connections = [
      connection(FIRST_ID, {
        lastPullResult: {
          status: "success",
          organizationName: "Acme Retail",
          networkCount: 1,
          applianceCount: 1,
          deviceCount: 3,
          describedDeviceCount: 1,
          requestCount: 4,
          warnings: [],
        },
      }),
      connection(SECOND_ID, {
        name: "Acme Campus",
        lastPullResult: {
          status: "success",
          organizationName: "Acme Campus",
          networkCount: 1,
          applianceCount: 1,
          deviceCount: 3,
          describedDeviceCount: 0,
          requestCount: 4,
          warnings: [],
        },
      }),
    ];

    await renderCard();

    expect(
      within(rows()[0]!).getByTestId("meraki-connection-note"),
    ).toHaveTextContent(
      "Fills in the model, serial number and firmware of 1 network device.",
    );
    expect(
      within(rows()[1]!).queryByTestId("meraki-connection-note"),
    ).toBeNull();
  });

  test("a connection of its own name, or on another region's dashboard, says which", async () => {
    connections = [
      connection(FIRST_ID, {
        name: "Stores (EMEA)",
        config: {
          region: "canada",
          organizationId: "549236",
          organizationName: "Acme Retail",
          readIntervalInMinutes: 60,
        },
      }),
    ];

    await renderCard();

    expect(
      within(rows()[0]!).getByTestId("meraki-connection-organization"),
    ).toHaveTextContent(/^Acme Retail · Canada \(dashboard\.meraki\.ca\)$/);
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-covered"),
    ).toHaveTextContent(/^Every hour · /);
  });

  test("each status in its own pill colour, the ones Cloud Connect's list uses", async () => {
    connections = [
      connection(FIRST_ID),
      refusedKey(SECOND_ID),
      connection(THIRD_ID, { name: "Off", isEnabled: false }),
    ];

    await renderCard();

    const pills: Array<string> = rows().map((row: HTMLElement) => {
      return (
        within(row)
          .getByTestId("meraki-connection-status")
          .querySelector('[data-testid="pill"]')?.textContent || ""
      );
    });
    expect(pills).toEqual(["Working", "Not working", "Off"]);
  });

  test("a connection that fails says why; one read in part says what is left, amber only for what to act on", async () => {
    connections = [
      connection(FIRST_ID, {
        name: "Unreachable",
        lastError:
          "The Meraki dashboard API could not be reached: connect ETIMEDOUT",
        lastSuccessfulPullAt: new Date("2026-10-24T10:00:00.000Z"),
        lastPullResult: {
          status: "failed",
          organizationName: "Acme Retail",
          networkCount: 312,
          applianceCount: 287,
          requestCount: 0,
          failureKind: "unavailable",
          warnings: [],
        },
      }),
      connection(SECOND_ID, {
        name: "Partial",
        lastPullResult: {
          status: "partial",
          organizationName: "Acme Campus",
          networkCount: 1200,
          applianceCount: 1200,
          requestCount: 900,
          trafficAnalysisOffNetworks: 3,
          analyticsNetworksWaiting: 770,
          wasRateLimited: true,
          warnings: [],
        },
      }),
    ];

    await renderCard();
    const [failing, partial]: Array<HTMLElement> = rows();

    expect(failing).toHaveAttribute("data-status", "failing");
    expect(
      within(failing!).getByTestId("meraki-connection-error"),
    ).toHaveTextContent("connect ETIMEDOUT");
    // Unreachable is tried again: Read now, not a new key.
    expect(
      within(failing!).getByTestId("meraki-connection-read-now"),
    ).toBeInTheDocument();
    // Not read: its covered line has no API calls to count.
    expect(
      within(failing!).getByTestId("meraki-connection-covered"),
    ).toHaveTextContent(/^Every 5 minutes · 312 networks · 287 appliances$/);

    // A name of its own: the organization it reads is said under it.
    expect(
      within(partial!).getByTestId("meraki-connection-organization"),
    ).toHaveTextContent(/^Acme Campus$/);
    expect(partial).toHaveAttribute("data-status", "partial");
    const notes: Array<HTMLElement> = within(partial!).getAllByTestId(
      "meraki-connection-note",
    );
    expect(
      notes.map((note: HTMLElement) => {
        return [note.getAttribute("data-tone"), note.textContent];
      }),
    ).toEqual([
      [
        "act",
        "Traffic analysis is off on 3 networks, so Meraki keeps no applications for them. Turn it on in the Meraki dashboard under Network-wide > General.",
      ],
      [
        "info",
        "The applications and clients of 770 networks wait for the next read, which carries on in a minute.",
      ],
      [
        "info",
        "Meraki asked OneUptime to slow down during the last read: other applications share the organization's API budget, and OneUptime reads more slowly until it is free.",
      ],
    ]);
    expect(notes[0]).toHaveClass("text-amber-800");
    expect(notes[1]).toHaveClass("text-gray-500");
  });

  test("Connect Meraki in the header connects another", async () => {
    await renderCard();

    fireEvent.click(screen.getByTestId("meraki-connect-another"));

    expect(onConnect).toHaveBeenCalledTimes(1);
  });

  test("a list that cannot load says why", async () => {
    getListMock.mockImplementation(async () => {
      throw new Error("Could not load the connections.");
    });

    await renderCard();

    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not load the connections.",
    );
  });

  test("a page opened at the connections - from a device's or a site's page, or a device Meraki has not read - lands on the card", async () => {
    window.history.pushState(
      {},
      "",
      "/dashboard/p/network-devices/traffic?source=meraki#traffic-meraki-connections",
    );
    const scrolled: Array<unknown> = [];
    Element.prototype.scrollIntoView = function (options?: unknown): void {
      scrolled.push(options);
    } as never;

    try {
      await renderCard();
      await act(async () => {
        jest.advanceTimersByTime(50);
      });

      const card: HTMLElement = screen
        .getByTestId("meraki-connections")
        .closest("#traffic-meraki-connections") as HTMLElement;
      // Marked for a moment, so the eye finds it, and brought into view.
      expect(card).toHaveAttribute(PAGE_ANCHOR_LANDED_ATTRIBUTE, "true");
      expect(scrolled.length).toBeGreaterThan(0);
    } finally {
      window.history.pushState({}, "", "/");
      delete (Element.prototype as unknown as Record<string, unknown>)[
        "scrollIntoView"
      ];
    }
  });

  test("a page opened anywhere else is not moved to the card", async () => {
    window.history.pushState({}, "", "/dashboard/p/network-devices/traffic");
    await renderCard();

    const card: HTMLElement = screen
      .getByTestId("meraki-connections")
      .closest("#traffic-meraki-connections") as HTMLElement;
    expect(card).not.toHaveAttribute(PAGE_ANCHOR_LANDED_ATTRIBUTE);
    window.history.pushState({}, "", "/");
  });

  test("the card is where a line over the traffic sends its Review", async () => {
    await renderCard();

    expect(
      screen
        .getByTestId("meraki-connections")
        .closest("#traffic-meraki-connections"),
    ).not.toBeNull();
  });
});

describe("one button, the next thing to do", () => {
  test("Read now queues a read, says it is reading, and refreshes the list and the page when it ends", async () => {
    await renderCard();

    fireEvent.click(
      within(rows()[0]!).getByTestId("meraki-connection-read-now"),
    );
    await flush();

    expect(
      String((apiPostMock.mock.calls[0]![0] as { url: unknown }).url),
    ).toContain(`/network-controller-connection/${FIRST_ID}/read-now`);
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-status"),
    ).toHaveTextContent("Reading now…");
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-read-now"),
    ).toBeDisabled();

    // Still reading: the same lastPulledAt.
    getItemMock.mockImplementation(async () => {
      return connection(FIRST_ID);
    });
    await act(async () => {
      jest.advanceTimersByTime(READ_NOW_POLL_MS);
    });
    await flush();
    expect(onChanged).not.toHaveBeenCalled();

    await endRead();

    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(getListMock.mock.calls.length).toBeGreaterThanOrEqual(2);
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-status"),
    ).toHaveTextContent("Working");
  });

  test("a connection that is off offers Turn on - never a Read now Meraki would refuse - and its next read is watched", async () => {
    connections = [connection(FIRST_ID, { isEnabled: false })];
    await renderCard();

    const row: HTMLElement = rows()[0]!;
    expect(row).toHaveAttribute("data-status", "off");
    expect(within(row).queryByTestId("meraki-connection-read-now")).toBeNull();
    // Off: how often it reads is not said.
    expect(
      within(row).getByTestId("meraki-connection-covered"),
    ).not.toHaveTextContent("Every 5 minutes");

    connections = [connection(FIRST_ID)];
    fireEvent.click(within(row).getByTestId("meraki-connection-turn-on"));
    await flush();

    expect(updateByIdMock.mock.calls[0]![0]).toMatchObject({
      id: new ObjectID(FIRST_ID),
      data: { isEnabled: true },
    });
    expect(onChanged).toHaveBeenCalledTimes(1);

    // Turned on, it is read within a minute: the row and the page show it by themselves.
    await endRead();

    expect(onChanged).toHaveBeenCalledTimes(2);
  });

  test("a key Meraki refused offers Update API key, which opens Edit on the key", async () => {
    connections = [refusedKey(FIRST_ID)];
    await renderCard();

    const row: HTMLElement = rows()[0]!;
    expect(row).toHaveAttribute("data-status", "failing");
    expect(within(row).queryByTestId("meraki-connection-read-now")).toBeNull();

    fireEvent.click(within(row).getByTestId("meraki-connection-update-key"));
    await flush();

    expect(screen.getByTestId("meraki-edit")).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByTestId("meraki-edit-key"));
  });
});

/*
 * #12692: a read watched here was asked about every five seconds on a
 * setInterval of its own, on and on in a tab left hidden.
 */
describe("a read watched here, only while the tab is shown", () => {
  const MINUTE: number = 60 * 1000;

  // Read now on the first row; the connection still reads as it did.
  async function startRead(): Promise<void> {
    await renderCard();
    fireEvent.click(
      within(rows()[0]!).getByTestId("meraki-connection-read-now"),
    );
    await flush();
    getItemMock.mockImplementation(async () => {
      return connection(FIRST_ID);
    });
  }

  test("hidden, nothing is asked; shown again, once at once, and every five seconds after", async () => {
    await startRead();

    await setTabVisibility("hidden");
    await advance(3 * MINUTE);
    expect(getItemMock).not.toHaveBeenCalled();

    await setTabVisibility("visible");
    expect(getItemMock).toHaveBeenCalledTimes(1);
    expect(onChanged).not.toHaveBeenCalled();
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-status"),
    ).toHaveTextContent("Reading now…");

    await advance(READ_NOW_POLL_MS - 1000);
    expect(getItemMock).toHaveBeenCalledTimes(1);
    await advance(1000);
    expect(getItemMock).toHaveBeenCalledTimes(2);
  });

  test("seven minutes after it started it is let go, though the tab was hidden all along: once shown, the list and the page read again", async () => {
    await startRead();
    const listReads: number = getListMock.mock.calls.length;

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(getItemMock).not.toHaveBeenCalled();
    expect(onChanged).not.toHaveBeenCalled();

    await setTabVisibility("visible");

    // Past its time, it is not asked about: it is let go.
    expect(getItemMock).not.toHaveBeenCalled();
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(getListMock.mock.calls.length).toBe(listReads + 1);
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-status"),
    ).not.toHaveTextContent("Reading now…");

    await advance(READ_NOW_POLL_MS * 4);
    expect(getItemMock).not.toHaveBeenCalled();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("an ask that outlasts the five seconds is left to land: none starts on top of it", async () => {
    await startRead();

    let answer: () => void = (): void => {};

    getItemMock.mockImplementation(() => {
      return new Promise((resolve: (value: unknown) => void) => {
        answer = (): void => {
          resolve(connection(FIRST_ID));
        };
      });
    });

    await advance(READ_NOW_POLL_MS);
    expect(getItemMock).toHaveBeenCalledTimes(1);

    // A minute goes by while it runs: not an ask among it.
    await advance(MINUTE);
    expect(getItemMock).toHaveBeenCalledTimes(1);

    getItemMock.mockImplementation(async () => {
      return connection(FIRST_ID);
    });
    await act(async () => {
      answer();
    });
    await flush();

    // The next five seconds ask once more, not the twelve it skipped.
    await advance(READ_NOW_POLL_MS);
    expect(getItemMock).toHaveBeenCalledTimes(2);
    expect(onChanged).not.toHaveBeenCalled();
  });
});

describe("the row's menu", () => {
  test("Turn off saves the switch and refreshes the page", async () => {
    await renderCard();

    await openMenu(rows()[0]!, "Turn off");

    expect(updateByIdMock.mock.calls[0]![0]).toMatchObject({
      id: new ObjectID(FIRST_ID),
      data: { isEnabled: false },
    });
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("Delete asks first, then deletes", async () => {
    await renderCard();

    await openMenu(rows()[0]!, "Delete");

    expect(screen.getByText("Delete this connection?")).toBeInTheDocument();
    expect(
      screen.getByText(
        "OneUptime stops reading Acme Retail. The traffic it read stays on the Traffic pages until it is 30 days old.",
      ),
    ).toBeInTheDocument();
    expect(deleteItemMock).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(deleteItemMock.mock.calls[0]![0]).toMatchObject({
      id: new ObjectID(FIRST_ID),
    });
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  test("Edit: a name and an interval - an empty key keeps the stored one, and nothing is tested", async () => {
    await renderCard();

    await openMenu(rows()[0]!, "Edit");

    expect(screen.getByTestId("meraki-edit")).toBeInTheDocument();
    expect(screen.getByTestId("meraki-edit-key")).toHaveValue("");
    // Opened from the menu, the dialog starts on its first field.
    expect(document.activeElement).not.toBe(
      screen.getByTestId("meraki-edit-key"),
    );
    fireEvent.change(screen.getByTestId("meraki-edit-name"), {
      target: { value: "Stores" },
    });
    chooseDropdownOption(
      within(screen.getByTestId("meraki-edit-interval")).getByRole("combobox"),
      /30/,
    );
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(testBodies()).toEqual([]);
    expect(updateByIdMock.mock.calls[0]![0]).toMatchObject({
      id: new ObjectID(FIRST_ID),
      data: { name: "Stores", config: { readIntervalInMinutes: 30 } },
    });
    expect(
      (updateByIdMock.mock.calls[0]![0] as { data: JSONObject }).data[
        "secrets"
      ],
    ).toBeUndefined();
    expect(
      screen.getByText("Saved. The connection is read again within a minute."),
    ).toBeInTheDocument();
    expect(onChanged).toHaveBeenCalledTimes(1);

    // Saved, it is read again: the next read is watched until it lands.
    await endRead();
    expect(onChanged).toHaveBeenCalledTimes(2);
  });

  test("Edit with a new key tests it against the connection's own organization first, then sends it, and only it", async () => {
    apiPostMock.mockImplementation(async (args: unknown) => {
      if (String((args as { url: unknown }).url).endsWith("/test")) {
        return {
          data: {
            provider: "meraki",
            status: "pass",
            message: "Reads 312 networks and 287 appliances in Acme Retail.",
            organizations: [{ id: "549236", name: "Acme Retail" }],
            organizationId: "549236",
            networkCount: 312,
            applianceCount: 287,
            durationMs: 1,
          },
        };
      }

      return { data: { queued: true } };
    });
    await renderCard();

    await openMenu(rows()[0]!, "Edit");
    fireEvent.change(screen.getByTestId("meraki-edit-key"), {
      target: { value: ` ${NEW_KEY} ` },
    });
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(testBodies()).toEqual([
      { connectionId: FIRST_ID, secrets: { apiKey: NEW_KEY } },
    ]);
    expect(
      JSON.parse(
        (updateByIdMock.mock.calls[0]![0] as { data: JSONObject }).data[
          "secrets"
        ] as string,
      ),
    ).toEqual({ apiKey: NEW_KEY });
  });

  test("a new key Meraki refuses is not saved: the dialog names the dashboard, and keeps the key to correct", async () => {
    apiPostMock.mockImplementation(async () => {
      return {
        data: {
          provider: "meraki",
          status: "fail",
          message:
            "Meraki answered the list of organizations with HTTP 401: Invalid API key",
          failureKind: "authentication",
          organizations: [],
          durationMs: 1,
        },
      };
    });
    connections = [refusedKey(FIRST_ID)];
    await renderCard();

    fireEvent.click(
      within(rows()[0]!).getByTestId("meraki-connection-update-key"),
    );
    await flush();
    fireEvent.change(screen.getByTestId("meraki-edit-key"), {
      target: { value: NEW_KEY },
    });
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(updateByIdMock).not.toHaveBeenCalled();
    const result: HTMLElement = within(
      screen.getByTestId("meraki-edit"),
    ).getByTestId("meraki-test-result");
    expect(result).toHaveAttribute("data-status", "fail");
    expect(result).toHaveTextContent(
      "The Meraki dashboard at dashboard.meraki.com did not accept this API key.",
    );
    // The edit dialog's key is the field above: no step to go back to.
    expect(within(result).queryByTestId("meraki-test-change-key")).toBeNull();
    expect(screen.getByTestId("meraki-edit-key")).toHaveValue(NEW_KEY);

    // Typing a new key clears the old answer.
    fireEvent.change(screen.getByTestId("meraki-edit-key"), {
      target: { value: `${NEW_KEY}0` },
    });
    expect(
      within(screen.getByTestId("meraki-edit")).queryByTestId(
        "meraki-test-result",
      ),
    ).toBeNull();
  });

  test("Edit without a name says so, and saves nothing", async () => {
    await renderCard();

    await openMenu(rows()[0]!, "Edit");
    fireEvent.change(screen.getByTestId("meraki-edit-name"), {
      target: { value: "  " },
    });
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(screen.getByText("Enter a name.")).toBeInTheDocument();
    expect(updateByIdMock).not.toHaveBeenCalled();
  });
});

describe("who may do what", () => {
  test("the gates name the connection as the page does, not the database's model", async () => {
    await renderCard();

    expect(gateOptions.length).toBeGreaterThan(0);
    gateOptions.forEach(
      (options: PermissionGateOptions | undefined, index: number) => {
        // Add devices asks about network devices too, in their own words.
        if (!(gateModels[index] instanceof NetworkControllerConnection)) {
          return;
        }

        expect(options).toEqual({ singularName: "Meraki connection" });
      },
    );
    expect(
      gateModels.filter((model: unknown): boolean => {
        return model instanceof NetworkControllerConnection;
      }).length,
    ).toBeGreaterThan(0);
  });

  test("a reader who may not change connections sees them without buttons, and why in words", async () => {
    gates[ModelAction.Create] = { isAllowed: false, disabledReason: LOCKED };
    gates[ModelAction.Update] = { isAllowed: false, disabledReason: LOCKED };
    gates[ModelAction.Delete] = { isAllowed: false, disabledReason: LOCKED };
    connections = [connection(FIRST_ID), refusedKey(SECOND_ID)];

    await renderCard();

    expect(rows()).toHaveLength(2);
    expect(screen.queryByTestId("meraki-connect-another")).toBeNull();
    expect(screen.queryByTestId("meraki-connection-read-now")).toBeNull();
    expect(screen.queryByTestId("meraki-connection-update-key")).toBeNull();
    expect(screen.queryByTestId("meraki-connection-more")).toBeNull();
    expect(screen.getByTestId("meraki-connections-locked")).toHaveTextContent(
      LOCKED,
    );
  });

  test("before the permissions load, nothing is offered and nothing is said", async () => {
    gates[ModelAction.Create] = { isAllowed: false };
    gates[ModelAction.Update] = { isAllowed: false };
    gates[ModelAction.Delete] = { isAllowed: false };

    await renderCard();

    expect(screen.queryByTestId("meraki-connection-read-now")).toBeNull();
    expect(screen.queryByTestId("meraki-connections-locked")).toBeNull();
  });

  test("who may delete but not edit gets a menu of Delete alone", async () => {
    gates[ModelAction.Update] = { isAllowed: false, disabledReason: LOCKED };

    await renderCard();

    fireEvent.click(within(rows()[0]!).getByTestId("meraki-connection-more"));
    await flush();

    expect(screen.queryByText("Edit")).toBeNull();
    expect(screen.queryByText("Turn off")).toBeNull();
    expect(screen.getByText("Delete")).toBeInTheDocument();
  });
});

describe("a project without a connection", () => {
  test("on a page that shows its flows: one line offering Meraki", async () => {
    connections = [];
    await renderCard({ offerWhenEmpty: true });

    const offer: HTMLElement = screen.getByTestId("meraki-offer");
    expect(offer).toHaveTextContent(/^Using Cisco Meraki\? Connect Meraki$/);
    expect(screen.queryByTestId("meraki-connections")).toBeNull();

    fireEvent.click(screen.getByTestId("meraki-offer-connect"));
    expect(onConnect).toHaveBeenCalledTimes(1);
  });

  test("never to who may not connect one", async () => {
    connections = [];
    gates[ModelAction.Create] = { isAllowed: false, disabledReason: LOCKED };

    await renderCard({ offerWhenEmpty: true });

    expect(screen.queryByTestId("meraki-offer")).toBeNull();
  });

  test("a connection after all: the list, not the offer", async () => {
    connections = [connection(FOURTH_ID)];

    await renderCard({ offerWhenEmpty: true });

    expect(screen.queryByTestId("meraki-offer")).toBeNull();
    expect(rows()).toHaveLength(1);
  });
});

describe("the organization's devices that are not network devices here", () => {
  const COUNTS: Array<JSONObject> = [
    {
      productType: "switch",
      addable: 40,
      withoutAddress: 0,
      taken: 0,
      archived: 0,
    },
    {
      productType: "wireless",
      addable: 70,
      withoutAddress: 0,
      taken: 0,
      archived: 0,
    },
    {
      productType: "appliance",
      addable: 0,
      withoutAddress: 8,
      taken: 0,
      archived: 0,
    },
    {
      productType: "camera",
      addable: 12,
      withoutAddress: 0,
      taken: 0,
      archived: 0,
    },
  ];

  function counted(
    id: string,
    counts: Array<JSONObject> = COUNTS,
    overrides: Record<string, unknown> = {},
  ): NetworkControllerConnection {
    return connection(id, {
      lastPullResult: {
        status: "success",
        organizationName: "Acme Retail",
        networkCount: 312,
        applianceCount: 287,
        requestCount: 245,
        warnings: [],
        unaddedDevices: counts,
      },
      ...overrides,
    });
  }

  function state(
    overrides: Partial<NetworkControllerDeviceAddState> = {},
  ): JSONObject {
    return toNetworkControllerDeviceAddStateJson({
      ...buildQueuedNetworkControllerDeviceAddState({
        request: { productTypes: ["switch", "wireless"], groupBySite: true },
        requestedByUserId: "55555555-5555-4555-8555-555555555555",
        now: new Date(NOW.getTime() - 60 * 1000),
      }),
      ...overrides,
    });
  }

  function lines(row: HTMLElement): Array<{ state: string; text: string }> {
    return within(row)
      .queryAllByTestId("meraki-connection-device-add")
      .map((line: HTMLElement) => {
        return {
          state: line.getAttribute("data-state") || "",
          text: line.textContent || "",
        };
      });
  }

  test("a read that counted them says how many of the kinds an ask starts with, with Add devices beside them", async () => {
    connections = [counted(FIRST_ID)];
    await renderCard();

    const row: HTMLElement = rows()[0]!;
    // The switches and access points: cameras are added when someone ticks them.
    expect(lines(row)).toEqual([
      {
        state: "not-added",
        text: "110 Meraki devices are not network devices here yet.Add devices",
      },
    ]);

    fireEvent.click(within(row).getByTestId("meraki-connection-add-devices"));
    await flush();

    expect(screen.getByTestId("modal-title")).toHaveTextContent(
      "Add Meraki devices",
    );
    expect(screen.getByTestId("meraki-add-devices")).toBeInTheDocument();
  });

  test("the count follows the kinds the last ask picked", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          request: { productTypes: ["camera"], groupBySite: true },
          finishedAt: "2026-10-20T00:00:00.000Z",
          updatedAt: "2026-10-20T00:00:00.000Z",
        }),
      }),
    ];
    await renderCard();

    expect(lines(rows()[0]!)[0]!.text).toContain(
      "12 Meraki devices are not network devices here yet.",
    );
  });

  test("one is said in the singular; none, or a read that counted nothing, says nothing", async () => {
    connections = [
      counted(FIRST_ID, [{ productType: "switch", addable: 1 }]),
      counted(SECOND_ID, [{ productType: "appliance", withoutAddress: 3 }]),
      connection(THIRD_ID),
    ];
    await renderCard();

    expect(lines(rows()[0]!)[0]!.text).toContain(
      "1 Meraki device is not a network device here yet.",
    );
    expect(lines(rows()[1]!)).toEqual([]);
    expect(lines(rows()[2]!)).toEqual([]);
  });

  test("the row's menu offers Add devices whenever it can be asked for - nothing counted too - and opens the dialog", async () => {
    connections = [connection(FIRST_ID)];
    await renderCard();

    await openMenu(rows()[0]!, "Add devices");

    expect(screen.getByTestId("meraki-add-devices")).toBeInTheDocument();
  });

  test("a connection that is off says nothing of them, and its menu offers no Add devices", async () => {
    connections = [counted(FIRST_ID, COUNTS, { isEnabled: false })];
    await renderCard();

    expect(lines(rows()[0]!)).toEqual([]);

    fireEvent.click(within(rows()[0]!).getByTestId("meraki-connection-more"));
    await flush();
    expect(screen.queryByText("Add devices")).toBeNull();
  });

  test("while Meraki refuses its key, the row says how many but offers only Update API key - an ask would fail on that key", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastSuccessfulPullAt: new Date("2026-10-24T10:00:00.000Z"),
        lastError:
          "Meraki answered the organization with HTTP 401: Invalid API key",
        lastPullResult: {
          status: "failed",
          organizationName: "Acme Retail",
          networkCount: 312,
          applianceCount: 287,
          requestCount: 0,
          failureKind: "authentication",
          warnings: [],
          // The last good read's counts, kept by the read that failed.
          unaddedDevices: COUNTS,
        },
      }),
    ];
    await renderCard();

    const row: HTMLElement = rows()[0]!;
    expect(
      within(row).getByTestId("meraki-connection-update-key"),
    ).toBeInTheDocument();
    expect(lines(row)).toEqual([
      {
        state: "not-added",
        text: "110 Meraki devices are not network devices here yet.",
      },
    ]);
    expect(
      within(row).queryByTestId("meraki-connection-add-devices"),
    ).toBeNull();

    fireEvent.click(within(row).getByTestId("meraki-connection-more"));
    await flush();
    expect(screen.getByText("Edit")).toBeInTheDocument();
    expect(screen.queryByText("Add devices")).toBeNull();
  });

  test("who may not change the connection, or not create network devices, reads how many - and is offered nothing", async () => {
    gates[ModelAction.Create] = { isAllowed: false };
    connections = [counted(FIRST_ID)];
    await renderCard();

    const row: HTMLElement = rows()[0]!;
    expect(lines(row)[0]!.text).toBe(
      "110 Meraki devices are not network devices here yet.",
    );
    expect(
      within(row).queryByTestId("meraki-connection-add-devices"),
    ).toBeNull();
  });

  test("an ask is followed while it runs, every few seconds, and the list and the page read again once it is done", async () => {
    connections = [counted(FIRST_ID, COUNTS, { lastDeviceAdd: state() })];
    await renderCard();

    expect(lines(rows()[0]!)).toEqual([
      { state: "adding", text: "Adding devices from Meraki…" },
    ]);
    // While it runs, there is no second ask to make.
    fireEvent.click(within(rows()[0]!).getByTestId("meraki-connection-more"));
    await flush();
    expect(screen.queryByText("Add devices")).toBeNull();

    getItemMock.mockImplementation(async () => {
      return counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Adding,
          updatedAt: NOW.toISOString(),
          toAddCount: 12,
          addedCount: 3,
        }),
      });
    });
    await act(async () => {
      jest.advanceTimersByTime(READ_NOW_POLL_MS);
    });
    await flush();

    expect(lines(rows()[0]!)).toEqual([
      {
        state: "adding",
        text: "Adding devices from Meraki: 3 of 12 so far.",
      },
    ]);
    expect(onChanged).not.toHaveBeenCalled();

    const done: JSONObject = state({
      status: NetworkControllerDeviceAddStatus.Done,
      updatedAt: NOW.toISOString(),
      finishedAt: NOW.toISOString(),
      toAddCount: 12,
      addedCount: 12,
    });
    getItemMock.mockImplementation(async () => {
      return counted(FIRST_ID, COUNTS, { lastDeviceAdd: done });
    });
    connections = [counted(FIRST_ID, COUNTS, { lastDeviceAdd: done })];
    await act(async () => {
      jest.advanceTimersByTime(READ_NOW_POLL_MS);
    });
    await flush();

    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(lines(rows()[0]!)[0]!.state).toBe("added");
    expect(lines(rows()[0]!)[0]!.text).toMatch(
      /^Added 12 network devices from Meraki /,
    );
    // The read's count is older than the ask: not said again until a read counts.
    expect(
      lines(rows()[0]!).map((line: { state: string }) => {
        return line.state;
      }),
    ).toEqual(["added"]);
  });

  test("an ask is followed only while the tab is shown: nothing while it is hidden, once on coming back (#12692)", async () => {
    connections = [counted(FIRST_ID, COUNTS, { lastDeviceAdd: state() })];
    await renderCard();

    getItemMock.mockImplementation(async () => {
      return counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Adding,
          updatedAt: NOW.toISOString(),
          toAddCount: 12,
          addedCount: 3,
        }),
      });
    });

    await setTabVisibility("hidden");
    await advance(2 * 60 * 1000);
    expect(getItemMock).not.toHaveBeenCalled();

    await setTabVisibility("visible");
    expect(getItemMock).toHaveBeenCalledTimes(1);
    expect(lines(rows()[0]!)).toEqual([
      {
        state: "adding",
        text: "Adding devices from Meraki: 3 of 12 so far.",
      },
    ]);

    await advance(READ_NOW_POLL_MS);
    expect(getItemMock).toHaveBeenCalledTimes(2);
    expect(onChanged).not.toHaveBeenCalled();
  });

  test("what an ask did, for a day: the devices and sites it added, and why the rest could not be added - one line a reason, the most common first", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-24T11:00:00.000Z",
          finishedAt: "2026-10-24T11:00:00.000Z",
          toAddCount: 110,
          addedCount: 105,
          createdSiteCount: 1,
          failedCount: 5,
          failureReasons: [
            {
              reason: "Another network device has this name.",
              count: 1,
              names: ["Core"],
            },
            {
              reason: "Probe not found or it does not belong to this project.",
              count: 4,
              names: ["Lobby", "Till", "Back office"],
            },
          ],
        }),
      }),
    ];
    await renderCard();

    expect(lines(rows()[0]!)).toEqual([
      {
        state: "added",
        text: "Added 105 network devices from Meraki 1\u00A0hour ago.",
      },
      { state: "sites-added", text: "Added 1 site for their Meraki networks." },
      {
        state: "failed-devices",
        text:
          "5 devices could not be added:" +
          "Probe not found or it does not belong to this project." +
          "4 devices, including Lobby, Till, Back office" +
          "Another network device has this name." +
          "1 device: Core",
      },
      // A read came after the ask: what it counted is said again.
      {
        state: "not-added",
        text: "110 Meraki devices are not network devices here yet.Add devices",
      },
    ]);
    expect(
      within(rows()[0]!)
        .getAllByTestId("meraki-connection-device-add")[0]!
        .getAttribute("data-tone"),
    ).toBe("done");

    /*
     * Each reason read as it is written - the server's English, on a
     * Persian page too, keeps its full stop at its end - with how many
     * devices it kept out, and which, to find them by.
     */
    const reasons: Array<HTMLElement> = within(
      within(rows()[0]!).getByTestId("meraki-connection-device-add-failures"),
    ).getAllByRole("listitem");
    expect(reasons).toHaveLength(2);
    const isolate: Element | null = reasons[0]!.querySelector("bdi");
    expect(isolate).not.toBeNull();
    expect(isolate!.getAttribute("dir")).toBe("ltr");
    expect(isolate!.textContent).toBe(
      "Probe not found or it does not belong to this project.",
    );
    expect(
      within(reasons[1]!).getByTestId(
        "meraki-connection-device-add-failure-devices",
      ).textContent,
    ).toBe("1 device: Core");
  });

  test("#10188's ask: every device refused for one reason is said once, with the count, not once a device", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          toAddCount: 5000,
          failedCount: 5000,
          remainingCount: 1300,
          withoutAddressCount: 700,
          failureReasons: [
            {
              reason:
                "User is not allowed to create on serialNumber column of Network Device. No permission allows it: the column is set by the server, not by a request.",
              count: 5000,
              names: ["AP-1", "AP-2", "AP-3"],
            },
          ],
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((line: { state: string; text: string }) => {
        return `${line.state}: ${line.text}`;
      }),
    ).toEqual([
      // What went wrong first, to act on; then what was left out, and why.
      "failed-devices: 5,000 devices could not be added:" +
        "User is not allowed to create on serialNumber column of Network Device. No permission allows it: the column is set by the server, not by a request." +
        "5,000 devices, including AP-1, AP-2, AP-3",
      "without-address: 700 devices have no address in Meraki (security appliances list none). Add them by hand at addresses your probe can reach, and Meraki fills in the rest.",
      "remaining: 1,300 more devices are left to add.Add the rest",
    ]);
    expect(
      within(rows()[0]!).getAllByTestId(
        "meraki-connection-device-add-failure-reason",
      ),
    ).toHaveLength(1);
  });

  test("what was left out, and why, in the words the dialog said it in; and nothing added because of it says only that", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          withoutAddressCount: 1,
          takenCount: 2,
          archivedCount: 3,
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((line: { state: string; text: string }) => {
        return `${line.state}: ${line.text}`;
      }),
    ).toEqual([
      "nothing-added: No devices were added 2\u00A0minutes ago.",
      "without-address: 1 device has no address in Meraki (security appliances list none). Add it by hand at an address your probe can reach, and Meraki fills in the rest.",
      "taken: 2 devices share their address, MAC address or serial number with network devices already here.",
      "archived: 3 devices are archived here, so they are not added again.",
    ]);
  });

  test("devices refused for more reasons than an ask keeps: the rest are counted on a line of their own", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          toAddCount: 12,
          addedCount: 2,
          failedCount: 10,
          failureReasons: [
            { reason: "Reason one.", count: 4, names: ["A", "B", "C"] },
            { reason: "Reason two.", count: 2, names: ["D", "E"] },
          ],
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((line: { state: string }) => {
        return line.state;
      }),
    ).toEqual(["added", "failed-devices", "failed-other-reasons"]);
    expect(lines(rows()[0]!)[2]!.text).toBe(
      "4 more devices could not be added for other reasons.",
    );
    expect(
      within(rows()[0]!)
        .getAllByTestId("meraki-connection-device-add-failure-devices")
        .map((each: HTMLElement) => {
          return each.textContent;
        }),
    ).toEqual(["4 devices, including A, B, C", "2 devices: D, E"]);
  });

  test("an ask an earlier OneUptime recorded - one failure a device - is said by reason too", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: {
          ...state({
            status: NetworkControllerDeviceAddStatus.Done,
            updatedAt: "2026-10-24T11:58:00.000Z",
            finishedAt: "2026-10-24T11:58:00.000Z",
            toAddCount: 5000,
            failedCount: 5000,
          }),
          failureReasons: undefined,
          failures: [
            { name: "Core", reason: "Refused for its serial number." },
            { name: "Lobby", reason: "Refused for its serial number." },
            { name: "Till", reason: "Refused for its serial number." },
          ],
        } as unknown as JSONObject,
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((line: { state: string; text: string }) => {
        return `${line.state}: ${line.text}`;
      }),
    ).toEqual([
      "failed-devices: 5,000 devices could not be added:" +
        "Refused for its serial number." +
        "3 devices: Core, Lobby, Till",
      "failed-other-reasons: 4,997 more devices could not be added for other reasons.",
    ]);
  });

  test("devices left past an ask's limit are said, with Add devices, until a read counts them", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          toAddCount: 5000,
          addedCount: 5000,
          remainingCount: 700,
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((line: { state: string; text: string }) => {
        return `${line.state}: ${line.text}`;
      }),
    ).toEqual([
      "added: Added 5,000 network devices from Meraki 2\u00A0minutes ago.",
      "remaining: 700 more devices are left to add.Add the rest",
    ]);
  });

  test("an ask with nothing to add says so", async () => {
    connections = [
      counted(FIRST_ID, [], {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
        }),
      }),
    ];
    await renderCard();

    expect(lines(rows()[0]!)).toEqual([
      {
        state: "nothing-added",
        text: "Nothing was added 2\u00A0minutes ago: every device of the kinds picked is a network device here already.",
      },
    ]);
  });

  test("an ask that failed as a whole says why, in red", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Failed,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          message:
            "You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
        }),
      }),
    ];
    await renderCard();

    const line: HTMLElement = within(rows()[0]!).getAllByTestId(
      "meraki-connection-device-add",
    )[0]!;
    expect(line).toHaveAttribute("data-tone", "error");
    expect(line).toHaveTextContent(
      "Devices could not be added from Meraki: You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
    );
    // It added nothing before it failed: nothing is said to be added.
    expect(
      lines(rows()[0]!).map((each: { state: string }) => {
        return each.state;
      }),
    ).toEqual(["add-failed"]);
  });

  test("an ask that failed half way says what it added first, then why it stopped", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Failed,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          toAddCount: 110,
          addedCount: 40,
          message:
            "You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
        }),
      }),
    ];
    await renderCard();

    expect(lines(rows()[0]!)).toEqual([
      {
        state: "added",
        text: "Added 40 network devices from Meraki 2\u00A0minutes ago.",
      },
      {
        state: "add-failed",
        text: "Devices could not be added from Meraki: You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
      },
    ]);
    expect(
      within(rows()[0]!)
        .getAllByTestId("meraki-connection-device-add")
        .map((each: HTMLElement) => {
          return each.getAttribute("data-tone");
        }),
    ).toEqual(["done", "error"]);
  });

  test("an ask that failed half way says the sites it added by then, and why devices could not be added", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastPulledAt: new Date("2026-10-24T11:00:00.000Z"),
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Failed,
          updatedAt: "2026-10-24T11:58:00.000Z",
          finishedAt: "2026-10-24T11:58:00.000Z",
          toAddCount: 110,
          addedCount: 40,
          createdSiteCount: 3,
          failedCount: 2,
          failureReasons: [
            { reason: "Something about these.", count: 2, names: ["A", "B"] },
          ],
          message:
            "You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((each: { state: string; text: string }) => {
        return `${each.state}: ${each.text}`;
      }),
    ).toEqual([
      "added: Added 40 network devices from Meraki 2 minutes ago.",
      "add-failed: Devices could not be added from Meraki: You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.",
      "sites-added: Added 3 sites for their Meraki networks.",
      "failed-devices: 2 devices could not be added:Something about these.2 devices: A, B",
    ]);
  });

  test("an ask whose worker was lost says it stopped, with the way to carry on", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Adding,
          updatedAt: new Date(
            NOW.getTime() - NETWORK_CONTROLLER_DEVICE_ADD_STALE_MS - 1000,
          ).toISOString(),
          toAddCount: 12,
          addedCount: 4,
        }),
      }),
    ];
    await renderCard();

    // What it added before its worker went quiet, as of its last word.
    expect(lines(rows()[0]!)).toEqual([
      {
        state: "added",
        text: "Added 4 network devices from Meraki 5\u00A0minutes ago.",
      },
      {
        state: "add-stopped",
        text: "Adding devices from Meraki stopped before it finished.Add the rest",
      },
    ]);
  });

  test("an ask that stopped before it added anything says only that it stopped", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Queued,
          requestedAt: new Date(
            NOW.getTime() -
              NETWORK_CONTROLLER_DEVICE_ADD_QUEUED_STALE_MS -
              1000,
          ).toISOString(),
          updatedAt: new Date(
            NOW.getTime() -
              NETWORK_CONTROLLER_DEVICE_ADD_QUEUED_STALE_MS -
              1000,
          ).toISOString(),
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((each: { state: string }) => {
        return each.state;
      }),
    ).toEqual(["add-stopped"]);
    // Nothing added, so there is no rest: what it set out to do, again.
    expect(
      within(rows()[0]!).getByTestId("meraki-connection-add-devices"),
    ).toHaveTextContent(/^Add devices$/);
  });

  test("an ask more than a day old is not said any more", async () => {
    connections = [
      counted(FIRST_ID, COUNTS, {
        lastDeviceAdd: state({
          status: NetworkControllerDeviceAddStatus.Done,
          updatedAt: "2026-10-22T11:00:00.000Z",
          finishedAt: "2026-10-22T11:00:00.000Z",
          addedCount: 3,
        }),
      }),
    ];
    await renderCard();

    expect(
      lines(rows()[0]!).map((line: { state: string }) => {
        return line.state;
      }),
    ).toEqual(["not-added"]);
  });

  test("once the dialog asks, the row says it is adding at once", async () => {
    connections = [counted(FIRST_ID)];
    apiPostMock.mockImplementation(async (request: unknown) => {
      const data: JSONObject = (request as { data: JSONObject }).data;

      return {
        data: {
          lastDeviceAdd: toNetworkControllerDeviceAddStateJson(
            buildQueuedNetworkControllerDeviceAddState({
              request: {
                productTypes: data["productTypes"] as Array<string>,
                groupBySite: true,
              },
              requestedByUserId: "55555555-5555-4555-8555-555555555555",
              now: NOW,
            }),
          ),
        },
      };
    });
    await renderCard();

    fireEvent.click(
      within(rows()[0]!).getByTestId("meraki-connection-add-devices"),
    );
    await flush();
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(screen.queryByTestId("meraki-add-devices")).toBeNull();
    expect(lines(rows()[0]!)).toEqual([
      { state: "adding", text: "Adding devices from Meraki…" },
    ]);
  });
});

/*
 * Connections that share a name (#11021): the card draws its list itself,
 * not through the shared list, so it marks them itself - a pill beside the
 * name in the card's own word for a connection, the day it was made, and
 * one note above the list - from the twins the server names. A read's
 * status, polled while it runs, renames nothing, so the twins are not
 * asked for again.
 */
describe("connections that share a name", () => {
  let readSharedNames: jest.Spied<typeof UniqueNamesApi.readSharedNames>;

  beforeEach(() => {
    readSharedNames = jest
      .spyOn(UniqueNamesApi, "readSharedNames")
      .mockResolvedValue({
        groups: [[FIRST_ID, SECOND_ID]],
        createdAt: {
          [FIRST_ID]: "2026-10-01T00:00:00.000Z",
          [SECOND_ID]: "2026-10-20T00:00:00.000Z",
        },
      });
  });

  test("each is marked beside its name, with the day it was made; the note above counts them", async () => {
    connections = [
      connection(FIRST_ID),
      connection(SECOND_ID),
      connection(THIRD_ID, { name: "Acme Campus" }),
    ];

    await renderCard();

    expect(readSharedNames).toHaveBeenCalledTimes(1);
    expect(readSharedNames).toHaveBeenCalledWith("NetworkControllerConnection");

    const [first, second, third] = rows();

    for (const row of [first!, second!]) {
      expect(within(row).getByTestId(TWIN_MARK_PILL_TEST_ID)).toHaveTextContent(
        "Same name as another Meraki connection",
      );
      expect(
        within(row).getByTestId(TWIN_MARK_CREATED_TEST_ID),
      ).toHaveTextContent("Created");
    }
    expect(within(third!).queryByTestId(TWIN_MARK_PILL_TEST_ID)).toBeNull();
    // The name is still the row's first words, its status pill beside it.
    expect(within(first!).getByTestId("meraki-connection-status")).toBeTruthy();

    expect(screen.getByTestId(TWIN_MARKS_NOTE_TEST_ID)).toHaveTextContent(
      "2 Meraki connections have the same name as another Meraki connection",
    );
  });

  test("a read's status, polled while it runs, does not ask for the twins again", async () => {
    connections = [connection(FIRST_ID), connection(SECOND_ID)];

    await renderCard();
    expect(readSharedNames).toHaveBeenCalledTimes(1);

    getItemMock.mockImplementation(async () => {
      return connection(FIRST_ID, {
        lastPulledAt: new Date("2026-10-24T11:59:00.000Z"),
      });
    });
    await act(async () => {
      jest.advanceTimersByTime(READ_NOW_POLL_MS * 2);
    });
    await flush();

    expect(readSharedNames).toHaveBeenCalledTimes(1);
  });

  test("no twins: nothing marked, nothing said", async () => {
    readSharedNames.mockResolvedValue({ groups: [], createdAt: {} });
    connections = [connection(FIRST_ID)];

    await renderCard();

    expect(screen.queryByTestId(TWIN_MARK_PILL_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(TWIN_MARKS_NOTE_TEST_ID)).toBeNull();
  });
});
