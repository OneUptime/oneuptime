import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { act, cleanup, render } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * #12426: A CLOUD'S OVERVIEW, SERVICES AND CHECKS PAGES READ AGAIN EVERY
 * MINUTE, AND ONLY WHILE THEY ARE SHOWN.
 *
 * Each ran a setInterval of its own: a minute's round of reads on and on
 * while the tab was hidden (an operator's Services page left open over a
 * weekend), and a new round every minute whether or not the last one had
 * landed - on a large cloud, where a round can outlast the minute, each
 * new read replaced the one still running, so the page never caught up.
 *
 * They now run on useVisibilityAwareInterval. The pages are drawn whole,
 * with only the network stood in for, every read written to a ledger:
 *
 *   - a round a minute after the page opened, and every minute after;
 *   - hidden for ten minutes, not a read; shown again, one round at once,
 *     then a minute later;
 *   - a round that outlasts the minute is left to land: the minutes while
 *     it runs read nothing, and the one after it has landed reads again.
 */

jest.setTimeout(120000);

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return ["ProjectOwner"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<unknown> } => {
        return { globalPermissions: ["Public", "User", "CurrentUser"] };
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
      getUserId: (): { toString: () => string } => {
        return {
          toString: () => {
            return "80000000-0000-4000-8000-000000000001";
          },
        };
      },
      getName: (): string => {
        return "Test User";
      },
      getEmail: (): string => {
        return "test@example.com";
      },
    },
  };
});

// A form is its own world with tests of its own.
jest.mock("../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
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

import OpenStackCloud from "../../../Models/DatabaseModels/OpenStackCloud";
import OpenStackCloudCheck from "../../../Models/DatabaseModels/OpenStackCloudCheck";
import OpenStackResource from "../../../Models/DatabaseModels/OpenStackResource";
import Route from "../../../Types/API/Route";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import OpenStackCloudChecks from "../../../../App/FeatureSet/Dashboard/src/Pages/OpenStack/View/Checks";
import OpenStackCloudOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/OpenStack/View/Index";
import OpenStackCloudServices from "../../../../App/FeatureSet/Dashboard/src/Pages/OpenStack/View/Services";

const CLOUD_ID: string = "0193c0de-7777-4aaa-8bbb-000000000007";
const NOW: Date = new Date("2026-11-05T10:00:00.000Z");
const MINUTE: number = 60_000;

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/openstack/${CLOUD_ID}`),
  currentProject: null,
  hasPaymentMethod: true,
} as unknown as PageComponentProps;

const SUMMARY: JSONObject = {
  regionCount: 1,
  availabilityZoneCount: 1,
  hypervisorCount: 4,
  instanceCount: 40,
  activeInstanceCount: 38,
  volumeCount: 20,
  networkCount: 6,
  routerCount: 2,
  floatingIpCount: 5,
  projectCount: 3,
  serviceCount: 12,
  downServiceCount: 0,
  vcpuCapacity: 64,
  vcpuAllocated: 32,
  memoryCapacityBytes: 274877906944,
  memoryAllocatedBytes: 137438953472,
  storageCapacityBytes: 1099511627776,
  storageUsedBytes: 549755813888,
};

/*
 * Every read a page makes, by what it reads ("getItem:cloud",
 * "getList:check", "post:/api/..."). A read `hold` picks waits until the
 * test lets it answer.
 */
const network: {
  reads: Array<string>;
  hold: ((read: string) => boolean) | null;
  held: Array<() => void>;
} = { reads: [], hold: null, held: [] };

function answer<T>(read: string, value: T): Promise<T> {
  network.reads.push(read);
  if (network.hold && network.hold(read)) {
    return new Promise<T>((resolve: (value: T) => void) => {
      network.held.push(() => {
        resolve(value);
      });
    });
  }
  return Promise.resolve(value);
}

function modelOf(modelType: unknown): string {
  if (modelType === OpenStackCloud) {
    return "cloud";
  }
  if (modelType === OpenStackCloudCheck) {
    return "check";
  }
  if (modelType === OpenStackResource) {
    return "resource";
  }
  return "other";
}

function routeOf(url: unknown): string {
  return String(url)
    .replace(/^https?:\/\/[^/]+/, "")
    .split(CLOUD_ID)
    .join(":cloud");
}

// What the page has read since the last time this was asked, in one order.
function takeReads(): Array<string> {
  const reads: Array<string> = network.reads.splice(0).sort();
  return reads;
}

async function settle(): Promise<void> {
  for (let i: number = 0; i < 30; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

interface PageCase {
  name: string;
  Page: React.FunctionComponent<PageComponentProps>;
  path: string;
  // A read every round waits on: held back, the round outlasts the minute.
  slowRead: string;
}

const PAGES: Array<PageCase> = [
  {
    name: "the Overview",
    Page: OpenStackCloudOverview,
    path: "",
    slowRead: "getItem:cloud",
  },
  {
    name: "the Services page",
    Page: OpenStackCloudServices,
    path: "/services",
    slowRead: "getItem:cloud",
  },
  {
    name: "the Checks page",
    Page: OpenStackCloudChecks,
    path: "/checks",
    slowRead: "getList:check",
  },
];

async function mount(page: PageCase): Promise<void> {
  goTo(`/dashboard/${PROJECT_ID}/openstack/${CLOUD_ID}${page.path}`);
  await act(async () => {
    render(
      <MemoryRouter>
        <page.Page {...PAGE_PROPS} />
      </MemoryRouter>,
    );
  });
  await settle();
  expect(network.reads).toContain(page.slowRead);
  network.reads.length = 0;
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  tickOnTheInterval();
  network.reads.length = 0;
  network.hold = null;
  network.held.length = 0;
  PermissionGate.clearPermissionPropsCache();
  TableFilterUrlState.resetClaimedKeys();
  window.localStorage.clear();

  jest
    .spyOn(PermissionGate, "check")
    .mockReturnValue({ isAllowed: true } as never);
  jest.spyOn(ModelAPI, "count").mockImplementation((async (options: {
    modelType: unknown;
  }) => {
    return answer(`count:${modelOf(options.modelType)}`, 0);
  }) as never);
  jest.spyOn(ModelAPI, "getItem").mockImplementation((async (options: {
    modelType: unknown;
  }) => {
    const cloud: OpenStackCloud = Object.assign(new OpenStackCloud(), {
      name: "prod-eu",
      otelCollectorStatus: "connected",
      lastSeenAt: new Date(),
    });
    return answer(`getItem:${modelOf(options.modelType)}`, cloud);
  }) as never);
  jest.spyOn(ModelAPI, "getList").mockImplementation((async (options: {
    modelType: unknown;
    skip?: number;
    limit?: number;
  }) => {
    const list: ListResult<OpenStackResource> = {
      data: [],
      count: 0,
      skip: options.skip || 0,
      limit: options.limit || 10,
    } as unknown as ListResult<OpenStackResource>;
    return answer(`getList:${modelOf(options.modelType)}`, list);
  }) as never);
  jest.spyOn(API, "get").mockImplementation((async (options: {
    url: unknown;
  }) => {
    return answer(`get:${routeOf(options.url)}`, { data: {} });
  }) as never);
  jest.spyOn(API, "post").mockImplementation((async (options: {
    url: unknown;
  }) => {
    return answer(`post:${routeOf(options.url)}`, { data: SUMMARY });
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
  window.localStorage.clear();
});

describe.each(PAGES)("$name of an OpenStack cloud", (page: PageCase) => {
  test("reads again a minute after it opened, and every minute after, and nothing in between", async () => {
    await mount(page);

    await advance(MINUTE - 1_000);
    expect(network.reads).toEqual([]);

    await advance(1_000);
    const round: Array<string> = takeReads();
    expect(round).toContain(page.slowRead);

    await advance(MINUTE - 1_000);
    expect(network.reads).toEqual([]);
    await advance(1_000);
    expect(takeReads()).toEqual(round);
  });

  test("hidden for ten minutes it reads nothing; shown again, one round at once, and the next a minute later", async () => {
    await mount(page);
    await advance(MINUTE);
    const round: Array<string> = takeReads();

    await setTabVisibility("hidden");
    await advance(10 * MINUTE);
    expect(network.reads).toEqual([]);

    await setTabVisibility("visible");
    expect(takeReads()).toEqual(round);

    await advance(MINUTE - 1_000);
    expect(network.reads).toEqual([]);
    await advance(1_000);
    expect(takeReads()).toEqual(round);
  });

  test("a round that outlasts the minute is left to land: the minutes while it runs read nothing, the one after it has landed reads again", async () => {
    await mount(page);
    await advance(MINUTE);
    const round: Array<string> = takeReads();

    network.hold = (read: string): boolean => {
      return read === page.slowRead;
    };
    await advance(MINUTE);
    expect(network.held).toHaveLength(1);
    takeReads();

    // Three minutes go by while it runs: not a read among them.
    await advance(3 * MINUTE);
    expect(network.reads).toEqual([]);

    // It lands, between two minutes...
    network.hold = null;
    for (const release of network.held.splice(0)) {
      release();
    }
    await settle();
    takeReads();

    // ...and the next minute reads one round, not the three it skipped.
    await advance(MINUTE);
    expect(takeReads()).toEqual(round);
  });
});
