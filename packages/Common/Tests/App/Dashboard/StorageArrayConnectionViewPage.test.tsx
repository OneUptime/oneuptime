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
 * #12692: A STORAGE ARRAY CONNECTION'S PAGE ASKS AGAIN, WHILE IT CHECKS,
 * ONLY WHILE ITS TAB IS SHOWN.
 *
 * While the probe had new settings it had not answered yet, the page
 * (Pages/StorageArray/ConnectionView, StorageArrayConnectionView) read the
 * connection every ten seconds on a setInterval of its own, on and on in a
 * tab left hidden. It reads through useVisibilityAwareInterval now. Drawn
 * for real - its arrays, its Connection card and Delete stood in for, as
 * they read nothing the poll does - it reads:
 *
 *   - the connection when drawn, and every ten seconds after until the
 *     probe has answered;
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

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
});

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: (): null => {
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StorageArray/Connection/StorageArrayConnectionArraysCard",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

// A reader who may only read the connection: the page draws no buttons.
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

import StorageArrayConnectionView from "../../../../App/FeatureSet/Dashboard/src/Pages/StorageArray/ConnectionView";
import { STORAGE_ARRAY_STATUS_POLL_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/StorageArray/Connection/StorageArrayConnectionView";
import StorageArrayConnection from "../../../Models/DatabaseModels/StorageArrayConnection";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import StorageArrayCollectionStatus from "../../../Types/StorageArray/Collection/StorageArrayCollectionStatus";
import StorageSystem from "../../../Types/StorageArray/StorageSystem";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";

const CONNECTION_ID: string = "7b7b7b7b-0000-4000-8000-000000000001";
const PROBE_ID: string = "7b7b7b7b-0000-4000-8000-000000000002";
const MINUTE: number = 60 * 1000;

// A FlashArray connection whose new settings the probe has not tried yet.
const CHECKING: Record<string, unknown> = {
  name: "Lab FlashArray",
  storageSystem: StorageSystem.PureStorageFlashArray,
  address: "https://flasharray.example.com",
  username: "oneuptime",
  isPasswordSet: true,
  collectionProbeId: new ObjectID(PROBE_ID),
  collectionProbe: { name: "Datacenter probe" },
  collectionIntervalInMinutes: 5,
  collectionStatus: StorageArrayCollectionStatus.Pending,
};

let stored: Record<string, unknown> = {};

function connection(): StorageArrayConnection {
  const item: StorageArrayConnection = new StorageArrayConnection();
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
    render(
      <StorageArrayConnectionView
        pageRoute={
          new Route(`/dashboard/storage-arrays/connections/${CONNECTION_ID}`)
        }
        currentProject={null}
        hasPaymentMethod={true}
      />,
    );
  });
  await flush();
}

function reads(): number {
  return getItemMock.mock.calls.length;
}

beforeEach(() => {
  jest.useFakeTimers();
  tickOnTheInterval();
  PermissionGate.clearPermissionPropsCache();
  stored = { ...CHECKING };

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockReturnValue(new ObjectID(CONNECTION_ID));

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    return connection();
  });

  getAllProbesMock.mockReset();
  getAllProbesMock.mockImplementation(async (): Promise<unknown> => {
    return [];
  });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("a storage array connection's page, while it checks", () => {
  test("reads the connection again every ten seconds until the probe has answered", async () => {
    await draw();

    expect(screen.getByText("Checking")).toBeInTheDocument();
    expect(reads()).toBe(1);

    stored = {
      ...CHECKING,
      collectionStatus: StorageArrayCollectionStatus.Succeeded,
    };

    await advance(STORAGE_ARRAY_STATUS_POLL_INTERVAL_IN_MS - 1000);
    expect(reads()).toBe(1);
    await advance(1000);
    expect(reads()).toBe(2);
    expect(screen.getByText("Collecting")).toBeInTheDocument();

    // Answered: it asks no more.
    await advance(STORAGE_ARRAY_STATUS_POLL_INTERVAL_IN_MS * 3);
    expect(reads()).toBe(2);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again ten seconds later", async () => {
    await draw();
    expect(reads()).toBe(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(reads()).toBe(1);

    await setTabVisibility("visible");
    expect(reads()).toBe(2);

    await advance(STORAGE_ARRAY_STATUS_POLL_INTERVAL_IN_MS - 1000);
    expect(reads()).toBe(2);
    await advance(1000);
    expect(reads()).toBe(3);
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

    await advance(STORAGE_ARRAY_STATUS_POLL_INTERVAL_IN_MS);
    expect(reads()).toBe(2);

    // A minute goes by while it runs: not a read among it.
    await advance(MINUTE);
    expect(reads()).toBe(2);

    getItemMock.mockImplementation(async (): Promise<unknown> => {
      return connection();
    });
    await act(async () => {
      answer();
    });
    await flush();

    // The next ten seconds read once more, not the six it skipped.
    await advance(STORAGE_ARRAY_STATUS_POLL_INTERVAL_IN_MS);
    expect(reads()).toBe(3);
  });
});
