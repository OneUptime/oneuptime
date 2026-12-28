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
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * #12692: AN XCP-NG CONNECTION'S CARD ASKS AGAIN, WHILE IT CHECKS, ONLY
 * WHILE ITS TAB IS SHOWN.
 *
 * While the probe had new settings it had not answered yet, the card read
 * the connection - and every probe of the project with it - every ten
 * seconds on a setInterval of its own, on and on in a tab left hidden. It
 * reads through useVisibilityAwareInterval now, and the connection alone:
 * the probes its edit form offers were read when the card opened. Drawn
 * for real, with only the network and the reader's permissions stood in
 * for, it reads:
 *
 *   - the connection and the probes when drawn; the connection alone every
 *     ten seconds after, until the probe has answered;
 *   - nothing while its tab is hidden; once when it is shown again, and ten
 *     seconds after that;
 *   - nothing more while a read outlasts the ten seconds.
 */

const getItemMock: MockFunction = getJestMockFunction();
const getAllProbesMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
    },
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/Probe", () => {
  return {
    __esModule: true,
    default: {
      getAllProbes: (...args: Array<unknown>): unknown => {
        return getAllProbesMock(...args);
      },
    },
  };
});

// A reader who may only read the connection: the card draws no buttons.
jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return [];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import XcpNgConnectionStatusCard from "../../../../App/FeatureSet/Dashboard/src/Components/XcpNg/XcpNgConnectionStatusCard";
import { XCP_NG_STATUS_POLL_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/XcpNg/XcpNgConnectionView";
import Probe from "../../../Models/DatabaseModels/Probe";
import XcpNgConnection from "../../../Models/DatabaseModels/XcpNgConnection";
import ObjectID from "../../../Types/ObjectID";
import XcpNgCollectionStatus from "../../../Types/XcpNg/XcpNgCollectionStatus";
import XcpNgConnectionType from "../../../Types/XcpNg/XcpNgConnectionType";
import PermissionGate from "../../../UI/Utils/PermissionGate";

const CONNECTION_ID: string = "7c7c7c7c-0000-4000-8000-000000000001";
const PROBE_ID: string = "7c7c7c7c-0000-4000-8000-000000000002";
const MINUTE: number = 60 * 1000;

// A Xen Orchestra connection whose new settings the probe has not tried yet.
const CHECKING: Record<string, unknown> = {
  name: "Lab Xen Orchestra",
  connectionType: XcpNgConnectionType.XenOrchestra,
  address: "https://xo.example.com",
  isOpenMetricsSecretSet: true,
  collectionProbeId: new ObjectID(PROBE_ID),
  collectionProbe: { name: "Datacenter probe" },
  collectionIntervalInMinutes: 5,
  collectionStatus: XcpNgCollectionStatus.Pending,
};

let stored: Record<string, unknown> = {};

function connection(): XcpNgConnection {
  const item: XcpNgConnection = new XcpNgConnection();
  item._id = CONNECTION_ID;
  Object.assign(item, stored);
  return item;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

async function draw(): Promise<void> {
  await act(async () => {
    render(<XcpNgConnectionStatusCard modelId={new ObjectID(CONNECTION_ID)} />);
  });
  await flush();
}

function connectionReads(): number {
  return getItemMock.mock.calls.length;
}

function probeReads(): number {
  return getAllProbesMock.mock.calls.length;
}

beforeEach(() => {
  jest.useFakeTimers();
  tickOnTheInterval();
  PermissionGate.clearPermissionPropsCache();
  stored = { ...CHECKING };

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    return connection();
  });

  getAllProbesMock.mockReset();
  getAllProbesMock.mockImplementation(async (): Promise<unknown> => {
    const probe: Probe = new Probe();
    probe._id = PROBE_ID;
    probe.name = "Datacenter probe";
    probe.isGlobalProbe = false;
    return [probe];
  });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("an XCP-NG connection's card, while it checks", () => {
  test("reads the connection again every ten seconds - the connection alone, not the probes - until the probe has answered", async () => {
    await draw();

    expect(screen.getByText("Checking")).toBeInTheDocument();
    expect(connectionReads()).toBe(1);
    expect(probeReads()).toBe(1);

    stored = { ...CHECKING, collectionStatus: XcpNgCollectionStatus.Succeeded };

    await advance(XCP_NG_STATUS_POLL_INTERVAL_IN_MS - 1000);
    expect(connectionReads()).toBe(1);
    await advance(1000);
    expect(connectionReads()).toBe(2);
    expect(probeReads()).toBe(1);
    expect(screen.getByText("Collecting")).toBeInTheDocument();

    // Answered: it asks no more.
    await advance(XCP_NG_STATUS_POLL_INTERVAL_IN_MS * 3);
    expect(connectionReads()).toBe(2);
    expect(probeReads()).toBe(1);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again ten seconds later", async () => {
    await draw();
    expect(connectionReads()).toBe(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(connectionReads()).toBe(1);

    await setTabVisibility("visible");
    expect(connectionReads()).toBe(2);

    await advance(XCP_NG_STATUS_POLL_INTERVAL_IN_MS - 1000);
    expect(connectionReads()).toBe(2);
    await advance(1000);
    expect(connectionReads()).toBe(3);
    expect(screen.getByText("Checking")).toBeInTheDocument();
  });

  test("a read that outlasts the ten seconds is left to land: none starts on top of it", async () => {
    await draw();

    let answer: () => void = (): void => {};

    getItemMock.mockImplementation((): Promise<unknown> => {
      return new Promise((resolve: (value: unknown) => void) => {
        answer = (): void => {
          resolve(connection());
        };
      });
    });

    await advance(XCP_NG_STATUS_POLL_INTERVAL_IN_MS);
    expect(connectionReads()).toBe(2);

    // A minute goes by while it runs: not a read among it.
    await advance(MINUTE);
    expect(connectionReads()).toBe(2);

    getItemMock.mockImplementation(async (): Promise<unknown> => {
      return connection();
    });
    await act(async () => {
      answer();
    });
    await flush();

    // The next ten seconds read once more, not the six it skipped.
    await advance(XCP_NG_STATUS_POLL_INTERVAL_IN_MS);
    expect(connectionReads()).toBe(3);
  });
});
