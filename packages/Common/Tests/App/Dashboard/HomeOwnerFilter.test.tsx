// UX rule: Docs/ux/README.md#a-products-first-page
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as fs from "fs";
import * as path from "path";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * HOME, FILTERED BY OWNER (#12701): the whole page, every card it mounts,
 * against an in-memory project whose records have owners.
 *
 * The project is shared by teams, as the issue's is: the SRE team owns the
 * checkout incident, the checkout monitor, the checkout SLO and the
 * Kubernetes upgrade; the Payments team owns the payment incident, an alert,
 * the ledger monitor and the ledger maintenance; Ada owns an alert of her
 * own; one incident has no owner. The reads answer the Owner chip's filter
 * as the server does (OwnedBy: any of the people and teams, none of them,
 * nobody, anybody), so what the page draws is what a filtered read returns.
 *
 * Home's open work is one request (#12710), answered here by the server's
 * own code (HomeOverviewServerStandIn): the filter the page sends is read
 * and put in each part's query by DashboardHomeOverviewAPI, and only the
 * database under it stands in. The chip's names, Upcoming maintenance and
 * the products' own open work are list reads of their own.
 *
 * What only the page can show: the Owner chip sits over the health card,
 * the filter a link brings in Home's address narrows the headline, the
 * strip, Needs attention and Upcoming maintenance - and every number and
 * link among them - while the project's totals, Setup and the products'
 * own open work stay the project's; the page says it is filtered, says
 * nothing open in words of its own, comes back whole on Clear all, never
 * shows an older answer over a newer one, and offers the chip only to a
 * role that may filter every kind Home counts.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

type LocaleData = Record<string, unknown>;

const EN: LocaleData = JSON.parse(
  fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
) as LocaleData;

function lookupNested(data: LocaleData, key: string): string | undefined {
  let cursor: unknown = data;
  for (const part of key.split(".")) {
    if (!cursor || typeof cursor !== "object") {
      return undefined;
    }
    cursor = (cursor as Record<string, unknown>)[part];
  }
  return typeof cursor === "string" ? cursor : undefined;
}

const getListMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const cacheListMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();
const setQueryStringMock: MockFunction = getJestMockFunction();
const setupSummaryMock: MockFunction = getJestMockFunction();

// The page's address: what Navigation reads and writes.
let address: URLSearchParams = new URLSearchParams();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          if (
            options &&
            typeof options === "object" &&
            (options as { keySeparator?: unknown }).keySeparator === false
          ) {
            const flat: unknown = EN[key];
            return typeof flat === "string"
              ? flat
              : (options as { defaultValue?: string }).defaultValue ?? key;
          }
          return (
            lookupNested(EN, key) ??
            (typeof EN[key] === "string" ? (EN[key] as string) : undefined) ??
            (typeof options === "string" ? options : key)
          );
        },
        i18n: { language: "en" },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      count: (...args: Array<unknown>) => {
        return countMock(...args);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Home/WelcomeChecklist/WelcomeChecklistApi",
  () => {
    return {
      __esModule: true,
      fetchWelcomeChecklist: () => {
        return Promise.resolve({
          audience: "set_up",
          goals: [],
          shouldAskForGoals: false,
          canChooseGoals: true,
          isHiddenForMe: false,
          isFinished: true,
          canSendEmail: true,
          steps: [],
          doneCount: 0,
          totalCount: 0,
        });
      },
      postWelcomeChecklist: () => {
        return Promise.resolve(null);
      },
      sendLegacyBrowserState: () => {
        return Promise.resolve(null);
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SetupHealth/SetupHealthApi",
  () => {
    return {
      __esModule: true,
      default: {
        getSummary: (...args: Array<unknown>) => {
          return setupSummaryMock(...args);
        },
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelListCache", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return cacheListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      navigate: (...args: Array<unknown>) => {
        return navigateMock(...args);
      },
      isOnThisPage: () => {
        return false;
      },
      isStartWith: () => {
        return false;
      },
      getCurrentPath: () => {
        return {
          toString: () => {
            return "/";
          },
        };
      },
      getQueryStringByName: (name: string): string | null => {
        return address.get(name);
      },
      getQueryString: (): string => {
        return address.toString();
      },
      setQueryString: (params: Record<string, string | null>): void => {
        setQueryStringMock(params);

        for (const [name, value] of Object.entries(params)) {
          if (value === null) {
            address.delete(name);
          } else {
            address.set(name, value);
          }
        }
      },
    },
  };
});

jest.mock("../../../UI/Utils/Analytics", () => {
  return {
    __esModule: true,
    default: {
      capture: () => {
        return undefined;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return currentProjectId;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return grantedPermissions;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: grantedPermissions };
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

import Home, {
  getChosenOwnedBy,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Home/Home";
import { isHomeOwnerFilterRefused } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOwnerFilter";
import {
  fetchHomeOverview,
  HomeOverviewLoad,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Alert from "../../../Models/DatabaseModels/Alert";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import Team from "../../../Models/DatabaseModels/Team";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import Route from "../../../Types/API/Route";
import Includes from "../../../Types/BaseDatabase/Includes";
import OwnedBy, {
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "../../../Types/BaseDatabase/OwnedBy";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { HomeOverviewSignal } from "../../../Types/Dashboard/DashboardHomeOverview";
import {
  HomeOverviewRequestSeen,
  HomeOverviewServerStandIn,
  HomeOverviewTableRead,
  standInForHomeOverviewServer,
} from "../../Helpers/HomeOverviewServerStandIn";

const PROJECT_ID: string = "65f00000000000000000cccc";
let currentProjectId: ObjectID | null = new ObjectID(PROJECT_ID);

const SRE_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0000000a0001";
const PAYMENTS_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0000000a0002";
const QUIET_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0000000a0003";
const ADA_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0000000b0001";

const SRE: string = `team:${SRE_TEAM_ID}`;
const PAYMENTS: string = `team:${PAYMENTS_TEAM_ID}`;
const QUIET: string = `team:${QUIET_TEAM_ID}`;
const ADA: string = `user:${ADA_ID}`;

const OWNER: Array<string> = [
  Permission.ProjectOwner,
  Permission.User,
  Permission.Public,
];

const VIEWER: Array<string> = [
  Permission.Viewer,
  Permission.User,
  Permission.Public,
];

/*
 * A role made of product roles: it reads every kind Home counts and the
 * owners of four of them, but not who owns an SLO.
 */
const READS_EVERY_KIND_BUT_NOT_SLO_OWNERS: Array<string> = [
  Permission.IncidentViewer,
  Permission.AlertViewer,
  Permission.MonitorViewer,
  Permission.ScheduledMaintenanceViewer,
  Permission.ReadServiceLevelObjective,
  Permission.User,
  Permission.Public,
];

let grantedPermissions: Array<string> = OWNER;

const OPEN_STATE: string = "65f000000000000000000001";
const RESOLVED_STATE: string = "65f000000000000000000002";
const SM_SCHEDULED: string = "65f000000000000000000011";
const SM_ONGOING: string = "65f000000000000000000012";
const SM_ENDED: string = "65f000000000000000000013";

const UNRESOLVED_LIST: Array<Record<string, unknown>> = [
  {
    id: new ObjectID(OPEN_STATE),
    _id: OPEN_STATE,
    isResolvedState: false,
    order: 1,
  },
  {
    id: new ObjectID(RESOLVED_STATE),
    _id: RESOLVED_STATE,
    isResolvedState: true,
    order: 2,
  },
];

const SM_STATES: Array<Record<string, unknown>> = [
  {
    id: new ObjectID(SM_SCHEDULED),
    _id: SM_SCHEDULED,
    order: 1,
    isScheduledState: true,
    isOngoingState: false,
    isEndedState: false,
    isResolvedState: false,
  },
  {
    id: new ObjectID(SM_ONGOING),
    _id: SM_ONGOING,
    order: 2,
    isScheduledState: false,
    isOngoingState: true,
    isEndedState: false,
    isResolvedState: false,
  },
  {
    id: new ObjectID(SM_ENDED),
    _id: SM_ENDED,
    order: 3,
    isScheduledState: false,
    isOngoingState: false,
    isEndedState: true,
    isResolvedState: false,
  },
];

// Who owns each record, by its id: "team:<id>" and "user:<id>".
const ownersOf: Map<string, Array<string>> = new Map();

function owned<TModel extends BaseModel>(
  modelType: { new (): TModel },
  number: number,
  owners: Array<string>,
  data: Record<string, unknown>,
): TModel {
  const id: string = `65f0000000000000000e${String(number).padStart(4, "0")}`;
  ownersOf.set(id, owners);

  return Object.assign(new modelType(), { _id: id, ...data });
}

interface ProjectData {
  incidents: Array<Incident>;
  alerts: Array<Alert>;
  notOperationalMonitors: Array<Monitor>;
  totalMonitors: number;
  ongoing: Array<ScheduledMaintenance>;
  upcoming: Array<ScheduledMaintenance>;
  slosAtRisk: Array<ServiceLevelObjective>;
  totalSlos: number;
  exceptions: Array<TelemetryException>;
}

function sharedProject(): ProjectData {
  const open: IncidentState = Object.assign(new IncidentState(), {
    name: "Investigating",
    color: new Color("#ef4444"),
  });

  return {
    incidents: [
      owned(Incident, 1, [SRE], {
        title: "Checkout API returning 503 errors",
        incidentNumberWithPrefix: "INC-1042",
        currentIncidentState: open,
      }),
      owned(Incident, 2, [PAYMENTS], {
        title: "Card payments timing out",
        incidentNumberWithPrefix: "INC-1043",
        currentIncidentState: open,
      }),
      owned(Incident, 3, [], {
        title: "Search results lagging",
        incidentNumberWithPrefix: "INC-1044",
        currentIncidentState: open,
      }),
    ],
    alerts: [
      owned(Alert, 4, [ADA], {
        title: "CPU above 90% on orders-db-1",
        alertNumberWithPrefix: "ALT-311",
      }),
      owned(Alert, 5, [PAYMENTS], {
        title: "Ledger disk almost full",
        alertNumberWithPrefix: "ALT-312",
      }),
    ],
    notOperationalMonitors: [
      owned(Monitor, 6, [SRE], { name: "checkout-api" }),
      owned(Monitor, 7, [PAYMENTS], { name: "ledger-db" }),
    ],
    totalMonitors: 6,
    ongoing: [
      owned(ScheduledMaintenance, 8, [PAYMENTS], {
        title: "Ledger failover drill",
        startsAt: new Date(Date.now() - 30 * 60 * 1000),
        endsAt: new Date(Date.now() + 30 * 60 * 1000),
      }),
    ],
    upcoming: [
      owned(ScheduledMaintenance, 9, [SRE], {
        title: "Kubernetes 1.31 upgrade",
        startsAt: new Date(Date.now() + 2 * 24 * 60 * 60 * 1000),
      }),
      owned(ScheduledMaintenance, 10, [PAYMENTS], {
        title: "Card vault key rotation",
        startsAt: new Date(Date.now() + 3 * 24 * 60 * 60 * 1000),
      }),
    ],
    slosAtRisk: [
      owned(ServiceLevelObjective, 11, [SRE], {
        name: "Checkout availability",
      }),
    ],
    totalSlos: 2,
    exceptions: [
      Object.assign(new TelemetryException(), {
        _id: "65f000000000000000090001",
        exceptionType: "ReferenceError",
        message: "checkoutSession is not defined",
        occuranceCount: 15,
        unhandled: true,
        lastSeenAt: new Date(),
      }),
    ],
  };
}

let project: ProjectData = sharedProject();

/*
 * Every read of a table: a list's rows ("list"), a part's count ("count"),
 * one of the two totals, which say whether the project has monitors and
 * SLOs at all ("total"), or a count of Your project's, which the browser
 * reads itself ("projectCount").
 */
interface Recorded {
  type: "list" | "count" | "total" | "projectCount";
  modelType: unknown;
  query: Record<string, unknown>;
}

let recorded: Array<Recorded> = [];

// The one request each read of Home's open work is, as the server saw it.
let standIn: HomeOverviewServerStandIn;

/*
 * Reads whose answer waits: while set, a read with an owner filter is
 * answered only once `releaseFilteredReads` is called, as a slow request.
 */
let isHoldingFilteredReads: boolean = false;
let heldReads: Array<() => void> = [];

function releaseFilteredReads(): void {
  const held: Array<() => void> = heldReads;
  heldReads = [];
  isHoldingFilteredReads = false;
  held.forEach((release: () => void) => {
    release();
  });
}

// Whether a record's owners match the filter, as the server's OwnedBy does.
function matchesOwners(id: string, ownedBy: OwnedBy): boolean {
  const owners: Array<string> = ownersOf.get(id) || [];
  const picked: Array<string> = [
    ...ownedBy.userIds.map((userId: string): string => {
      return `user:${userId}`;
    }),
    ...ownedBy.teamIds.map((teamId: string): string => {
      return `team:${teamId}`;
    }),
  ];
  const isOwnedByPicked: boolean = owners.some((owner: string): boolean => {
    return picked.includes(owner);
  });

  switch (ownedBy.match) {
    case OwnedByMatch.AnyOf:
      return isOwnedByPicked;
    case OwnedByMatch.NoneOf:
      return !isOwnedByPicked;
    case OwnedByMatch.AnyOwner:
      return owners.length > 0;
    case OwnedByMatch.NoOwner:
      return owners.length === 0;
  }

  return false;
}

/*
 * The rows of a part, as the database holds them, and of the kind asked - or
 * of the exceptions signal, read in the same request for a project that uses
 * Exceptions (#12726).
 */
function partRowsOf(
  modelType: unknown,
  query: Record<string, unknown> = {},
): Array<BaseModel> {
  if (modelType === TelemetryException) {
    // A kind with no owners: the server refuses a filter by them.
    if (query[OWNED_BY_QUERY_KEY] !== undefined) {
      throw new Error("Exceptions have no owners.");
    }

    return project.exceptions;
  }
  if (modelType === Incident) {
    return project.incidents;
  }
  if (modelType === Alert) {
    return project.alerts;
  }
  if (modelType === Monitor) {
    return project.notOperationalMonitors;
  }
  if (modelType === ServiceLevelObjective) {
    return project.slosAtRisk;
  }
  if (modelType === ScheduledMaintenance) {
    // The server reads the events in progress: the Ongoing state's.
    return project.ongoing;
  }
  throw new Error(`Unexpected read of ${String(modelType)}`);
}

// What a database read answers: at once, or once released while held.
function databaseAnswer<T>(value: T, isFiltered: boolean): Promise<T> {
  if (isFiltered && isHoldingFilteredReads) {
    return new Promise((resolve: (answered: T) => void) => {
      heldReads.push(() => {
        resolve(value);
      });
    });
  }

  return Promise.resolve(value);
}

function filteredRows(
  rows: Array<BaseModel>,
  query: Record<string, unknown>,
): Array<BaseModel> {
  const ownedBy: unknown = query[OWNED_BY_QUERY_KEY];

  if (!(ownedBy instanceof OwnedBy)) {
    return rows;
  }

  return rows.filter((row: BaseModel): boolean => {
    return matchesOwners(String(row._id), ownedBy);
  });
}

function answer(): void {
  standIn = standInForHomeOverviewServer({
    incidentStates: (): Array<unknown> => {
      return UNRESOLVED_LIST;
    },
    alertStates: (): Array<unknown> => {
      return UNRESOLVED_LIST;
    },
    maintenanceStates: (): Array<unknown> => {
      return SM_STATES;
    },
    findBy: (read: HomeOverviewTableRead): Promise<Array<BaseModel>> => {
      recorded.push({
        type: "list",
        modelType: read.modelType,
        query: read.query,
      });

      return databaseAnswer(
        filteredRows(partRowsOf(read.modelType, read.query), read.query).slice(
          0,
          read.limit,
        ),
        read.query[OWNED_BY_QUERY_KEY] !== undefined,
      );
    },
    countBy: (read: HomeOverviewTableRead): Promise<number> => {
      // A total reads every monitor or SLO; a part, those with a problem.
      const isTotal: boolean =
        (read.modelType === Monitor &&
          read.query["currentMonitorStatus"] === undefined) ||
        (read.modelType === ServiceLevelObjective &&
          read.query["sloStatus"] === undefined);

      recorded.push({
        type: isTotal ? "total" : "count",
        modelType: read.modelType,
        query: read.query,
      });

      if (isTotal) {
        return Promise.resolve(
          read.modelType === Monitor
            ? project.totalMonitors
            : project.totalSlos,
        );
      }

      return databaseAnswer(
        filteredRows(partRowsOf(read.modelType, read.query), read.query).length,
        read.query[OWNED_BY_QUERY_KEY] !== undefined,
      );
    },
  });

  cacheListMock.mockImplementation((...args: Array<unknown>) => {
    const request: { modelType: unknown } = args[0] as { modelType: unknown };
    const rows: Array<unknown> =
      request.modelType === ScheduledMaintenanceState
        ? SM_STATES
        : UNRESOLVED_LIST;

    return Promise.resolve({
      data: rows,
      count: rows.length,
      skip: 0,
      limit: rows.length,
    });
  });

  getListMock.mockImplementation((...args: Array<unknown>) => {
    const request: {
      modelType: unknown;
      query: Record<string, unknown>;
      limit: number;
    } = args[0] as {
      modelType: unknown;
      query: Record<string, unknown>;
      limit: number;
    };
    const ownedBy: unknown = request.query[OWNED_BY_QUERY_KEY];

    recorded.push({
      type: "list",
      modelType: request.modelType,
      query: request.query,
    });

    // The Owner chip naming the teams a link picked.
    if (request.modelType === Team) {
      const teams: Array<Team> = [
        Object.assign(new Team(), { _id: SRE_TEAM_ID, name: "SRE" }),
        Object.assign(new Team(), { _id: PAYMENTS_TEAM_ID, name: "Payments" }),
        Object.assign(new Team(), { _id: QUIET_TEAM_ID, name: "Quiet" }),
      ];

      return Promise.resolve({
        data: teams,
        count: teams.length,
        skip: 0,
        limit: request.limit,
      });
    }

    let rows: Array<BaseModel> = [];

    // Upcoming maintenance reads its own list: the windows yet to start.
    if (request.modelType === ScheduledMaintenance) {
      const ids: Array<string> = (
        request.query["currentScheduledMaintenanceStateId"] as Includes
      ).values.map((value: unknown): string => {
        return String(value);
      });
      rows = ids.includes(SM_ONGOING) ? project.ongoing : project.upcoming;
    } else if (request.modelType !== undefined) {
      rows = [];
    }

    if (ownedBy instanceof OwnedBy) {
      rows = rows.filter((row: BaseModel): boolean => {
        return matchesOwners(String(row._id), ownedBy);
      });
    }

    const result: Record<string, unknown> = {
      data: rows.slice(0, request.limit),
      count: rows.length,
      skip: 0,
      limit: request.limit,
    };

    if (ownedBy && isHoldingFilteredReads) {
      return new Promise((resolve: (value: unknown) => void) => {
        heldReads.push(() => {
          resolve(result);
        });
      });
    }

    return Promise.resolve(result);
  });

  countMock.mockImplementation((...args: Array<unknown>) => {
    const request: { modelType: unknown; query: Record<string, unknown> } =
      args[0] as { modelType: unknown; query: Record<string, unknown> };

    recorded.push({
      type: "projectCount",
      modelType: request.modelType,
      query: request.query,
    });

    return Promise.resolve(0);
  });
}

/*
 * The reads of four of the kinds Home counts, as the server makes them for
 * the batch (maintenance has two reads: the batch's, and its card's).
 */
const BATCH_KINDS: Array<{ new (): BaseModel }> = [
  Incident,
  Alert,
  Monitor,
  ServiceLevelObjective,
];

function listReadsOf(modelType: unknown): Array<Recorded> {
  return recorded.filter((entry: Recorded): boolean => {
    return entry.type === "list" && entry.modelType === modelType;
  });
}

function lastListReadOf(modelType: unknown): Recorded {
  const reads: Array<Recorded> = listReadsOf(modelType);
  expect(reads.length).toBeGreaterThan(0);
  return reads[reads.length - 1]!;
}

// The maintenance read of the batch (in progress) or of its card (upcoming).
function lastMaintenanceReadOf(stateId: string): Recorded {
  const reads: Array<Recorded> = listReadsOf(ScheduledMaintenance).filter(
    (entry: Recorded): boolean => {
      return (
        entry.query["currentScheduledMaintenanceStateId"] as Includes
      ).values
        .map((value: unknown): string => {
          return String(value);
        })
        .includes(stateId);
    },
  );
  expect(reads.length).toBeGreaterThan(0);
  return reads[reads.length - 1]!;
}

function ownerFilterSent(entry: Recorded): unknown {
  const ownedBy: unknown = entry.query[OWNED_BY_QUERY_KEY];
  return ownedBy instanceof OwnedBy ? ownedBy.toJSON() : ownedBy;
}

// Home's address with its Owner chip set, as a link or Back brings it.
function openWithOwners(facets: Record<string, unknown>): void {
  address = new URLSearchParams();
  address.set("home-facets", JSON.stringify(facets));
}

const PROJECT: Project = Object.assign(new Project(), {
  _id: PROJECT_ID,
  name: "Acme Commerce",
});

function Page(): React.ReactElement {
  return (
    <MemoryRouter>
      <Home
        pageRoute={RouteMap[PageMap.HOME] as Route}
        currentProject={PROJECT}
        hasPaymentMethod={true}
        projects={[PROJECT]}
        isLoadingProjects={false}
      />
    </MemoryRouter>
  );
}

async function renderHome(): Promise<void> {
  await act(async () => {
    render(<Page />);
  });
  await waitFor(() => {
    expect(screen.getByTestId("home-health-headline")).toBeInTheDocument();
  });
}

function hrefOf(testId: string): string {
  return screen.getByTestId(testId).closest("a")?.getAttribute("href") || "";
}

// The chips a link sets on a list: its "<key>-facets" parameter, read back.
function chipsInLink(href: string, listKey: string): Record<string, unknown> {
  const search: string = href.split("?")[1] || "";
  const value: string | null = new URLSearchParams(search).get(
    `${listKey}-facets`,
  );

  expect({ href, hasChips: value !== null }).toEqual({ href, hasChips: true });

  return JSON.parse(value!) as Record<string, unknown>;
}

beforeEach(() => {
  window.localStorage.clear();
  ProjectProducts.reset();
  currentProjectId = new ObjectID(PROJECT_ID);
  grantedPermissions = OWNER;
  ownersOf.clear();
  project = sharedProject();
  recorded = [];
  address = new URLSearchParams();
  isHoldingFilteredReads = false;
  heldReads = [];
  setupSummaryMock.mockResolvedValue({ counts: { needsALook: 2 } } as never);
  answer();
});

afterEach(() => {
  cleanup();
  // The server's services and API.post, as they were.
  jest.restoreAllMocks();
  getListMock.mockReset();
  countMock.mockReset();
  cacheListMock.mockReset();
  navigateMock.mockReset();
  setQueryStringMock.mockReset();
  setupSummaryMock.mockReset();
  ProjectProducts.reset();
});

describe("Home opens on the whole project", () => {
  test("with the Owner chip right over the health card, filtering nothing", async () => {
    await renderHome();

    const chipRow: HTMLElement = screen.getByTestId("home-owner-filter");

    expect(within(chipRow).getByTestId("filter-chip")).toHaveTextContent(
      "Owner",
    );
    expect(
      chipRow.compareDocumentPosition(
        screen.getByTestId("home-project-health"),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(screen.queryByTestId("facet-filter-bar-clear-all")).toBeNull();

    // Every read is the project's, and the page says nothing of a filter.
    for (const modelType of BATCH_KINDS) {
      expect(ownerFilterSent(lastListReadOf(modelType))).toBeUndefined();
    }
    expect(ownerFilterSent(lastMaintenanceReadOf(SM_ONGOING))).toBeUndefined();
    expect(
      ownerFilterSent(lastMaintenanceReadOf(SM_SCHEDULED)),
    ).toBeUndefined();
    expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
      "3 active incidents",
    );
    expect(screen.queryByTestId("home-health-owner-scope")).toBeNull();
    expect(
      screen.getByText(
        "What is open in this project right now, most urgent first. Open a row to respond.",
      ),
    ).toBeInTheDocument();
  });

  test("and keeps no filter in its address", async () => {
    await renderHome();

    expect(address.get("home-facets")).toBeNull();
    for (const call of setQueryStringMock.mock.calls) {
      expect((call[0] as Record<string, unknown>)["home-facets"]).toBeNull();
    }
  });
});

describe("a link filtered by the SRE team", () => {
  beforeEach(() => {
    openWithOwners({ selectedOwnerKeys: [SRE], ownerOperator: "is" });
  });

  test("asks every kind Home counts for what the team owns, in the one request", async () => {
    await renderHome();

    const sreFilter: Record<string, unknown> = new OwnedBy({
      match: OwnedByMatch.AnyOf,
      teamIds: [SRE_TEAM_ID],
    }).toJSON();

    // Every part and both totals in one request, which carries the filter.
    expect(standIn.requests).toHaveLength(1);
    expect(standIn.requests[0]!.parts).toHaveLength(5);
    expect(standIn.requests[0]!.totals).toHaveLength(2);
    expect(standIn.requests[0]!.owners).toEqual(sreFilter);

    // The server puts it in each part's own query.
    for (const modelType of BATCH_KINDS) {
      expect(ownerFilterSent(lastListReadOf(modelType))).toEqual(sreFilter);
      // One read of each kind: the filter rides in the read, not a second one.
      expect(listReadsOf(modelType)).toHaveLength(1);
    }
    expect(ownerFilterSent(lastMaintenanceReadOf(SM_ONGOING))).toEqual(
      sreFilter,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("home-upcoming-maintenance"),
      ).toBeInTheDocument();
    });
    expect(ownerFilterSent(lastMaintenanceReadOf(SM_SCHEDULED))).toEqual(
      sreFilter,
    );
  });

  test("the totals that say whether the project has monitors and SLOs stay the project's", async () => {
    await renderHome();

    const totals: Array<Recorded> = recorded.filter(
      (entry: Recorded): boolean => {
        return entry.type === "total";
      },
    );

    expect(
      totals.map((entry: Recorded): unknown => {
        return entry.modelType;
      }),
    ).toEqual(expect.arrayContaining([Monitor, ServiceLevelObjective]));
    for (const entry of totals) {
      expect(entry.query[OWNED_BY_QUERY_KEY]).toBeUndefined();
    }

    // Each part counts what the team owns, as its rows are.
    const partCounts: Array<Recorded> = recorded.filter(
      (entry: Recorded): boolean => {
        return entry.type === "count";
      },
    );

    expect(partCounts).toHaveLength(5);
    for (const entry of partCounts) {
      expect(ownerFilterSent(entry)).toEqual(
        new OwnedBy({
          match: OwnedByMatch.AnyOf,
          teamIds: [SRE_TEAM_ID],
        }).toJSON(),
      );
    }

    // Your project counts the whole project's, whoever owns what.
    const projectCounts: Array<Recorded> = recorded.filter(
      (entry: Recorded): boolean => {
        return entry.type === "projectCount";
      },
    );

    expect(projectCounts.length).toBeGreaterThan(0);
    for (const entry of projectCounts) {
      expect(entry.query[OWNED_BY_QUERY_KEY]).toBeUndefined();
    }
  });

  test("the headline, the strip and Needs attention count only what the team owns", async () => {
    await renderHome();

    expect(screen.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "incidents",
    );
    expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
      "1 active incident",
    );
    expect(screen.getByTestId("home-stat-active-incidents")).toHaveTextContent(
      "1",
    );
    expect(screen.getByTestId("home-stat-active-alerts")).toHaveTextContent(
      "0",
    );
    expect(
      screen.getByTestId("home-stat-not-operational-monitors"),
    ).toHaveTextContent("1");
    expect(
      screen.getByTestId("home-stat-ongoing-maintenance"),
    ).toHaveTextContent("0");
    expect(
      screen.getByTestId("home-stat-slos-needing-attention"),
    ).toHaveTextContent("1");

    const incidents: HTMLElement = screen.getByTestId(
      "home-attention-group-incidents",
    );
    expect(incidents).toHaveTextContent("Checkout API returning 503 errors");
    expect(incidents).not.toHaveTextContent("Card payments timing out");
    expect(incidents).not.toHaveTextContent("Search results lagging");
    expect(screen.queryByTestId("home-attention-group-alerts")).toBeNull();
    expect(
      screen.getByTestId("home-attention-group-monitors"),
    ).toHaveTextContent("checkout-api");
    expect(
      screen.getByTestId("home-attention-group-monitors"),
    ).not.toHaveTextContent("ledger-db");
  });

  test("the page says it is filtered, under the headline and over the list", async () => {
    await renderHome();

    expect(screen.getByTestId("home-health-owner-scope")).toHaveTextContent(
      "Counting only what matches the owner filter.",
    );
    expect(
      screen.getByText(
        "What is open right now that matches the owner filter, most urgent first. Open a row to respond.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(
        "What is open in this project right now, most urgent first. Open a row to respond.",
      ),
    ).toBeNull();
    expect(screen.getByTestId("facet-filter-bar-clear-all")).toBeVisible();
  });

  test("Upcoming maintenance lists the team's windows and says it is filtered", async () => {
    await renderHome();

    await waitFor(() => {
      expect(
        screen.getByTestId("home-upcoming-maintenance"),
      ).toBeInTheDocument();
    });

    const card: HTMLElement = screen.getByTestId("home-upcoming-maintenance");

    expect(card).toHaveTextContent("Kubernetes 1.31 upgrade");
    expect(card).not.toHaveTextContent("Card vault key rotation");
    expect(card).toHaveTextContent(
      "The next scheduled maintenance windows that match the owner filter, soonest first.",
    );
  });

  test("every number and View all opens its list with the Owner chip set to the team", async () => {
    await renderHome();

    await waitFor(() => {
      expect(
        screen.getByTestId("home-upcoming-maintenance"),
      ).toBeInTheDocument();
    });

    for (const [testId, listKey] of [
      ["home-stat-active-incidents-tile", "incidents-table"],
      ["home-stat-active-alerts-tile", "alerts-table"],
      ["home-stat-not-operational-monitors-tile", "monitors-table"],
      ["home-stat-ongoing-maintenance-tile", "scheduled-maintenance-table"],
      ["home-stat-slos-needing-attention-tile", "slos-table"],
      ["home-attention-group-incidents-view-all", "incidents-table"],
      ["home-attention-group-monitors-view-all", "monitors-table"],
      ["home-attention-group-slos-view-all", "slos-table"],
      ["home-upcoming-view-all", "all-scheduled-maintenance-events-table"],
    ] as Array<[string, string]>) {
      const chips: Record<string, unknown> = chipsInLink(
        hrefOf(testId),
        listKey,
      );

      expect({
        testId,
        owners: chips["selectedOwnerKeys"],
        operator: chips["ownerOperator"],
      }).toEqual({ testId, owners: [SRE], operator: "is" });
    }

    // The SLOs at risk keep their own chips beside the team's.
    const sloChips: Record<string, unknown> = chipsInLink(
      hrefOf("home-stat-slos-needing-attention-tile"),
      "slos-table",
    );
    expect(sloChips["facetSelections"]).toEqual(
      expect.objectContaining({
        sloStatus: [SloStatus.AtRisk, SloStatus.BudgetExhausted],
      }),
    );
  });
});

describe("filtered, with nothing open among what the filter matches", () => {
  beforeEach(() => {
    openWithOwners({ selectedOwnerKeys: [QUIET], ownerOperator: "is" });
  });

  test("the headline says so in its own words, never All systems operational", async () => {
    await renderHome();

    expect(screen.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "owners-clear",
    );
    expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
      "Nothing open matches the owner filter",
    );
    expect(screen.getByTestId("home-health-summary")).toHaveTextContent(
      "Clear the filter to see the whole project.",
    );
    // The headline names the filter already: no second line saying it.
    expect(screen.queryByTestId("home-health-owner-scope")).toBeNull();
  });

  test("Needs attention says nothing open matches, and that what the filter leaves out is not listed", async () => {
    await renderHome();

    const empty: HTMLElement = screen.getByTestId("home-attention-empty");

    expect(empty).toHaveAttribute("data-state", "owners-clear");
    expect(empty).toHaveTextContent("Nothing open matches the owner filter");
    expect(empty).toHaveTextContent(
      "Anything the filter leaves out is not listed here.",
    );
    expect(empty).not.toHaveTextContent("Nothing needs your attention");
  });

  test("a project with no monitors is never asked to create one under a filter", async () => {
    project.notOperationalMonitors = [];
    project.totalMonitors = 0;

    await renderHome();

    expect(screen.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "owners-clear",
    );
    expect(screen.queryByTestId("home-health-create-monitor")).toBeNull();
    expect(screen.getByTestId("home-health-headline")).not.toHaveTextContent(
      "Nothing is being monitored yet",
    );
  });

  test("Upcoming maintenance is left out when nothing coming up matches", async () => {
    await renderHome();

    await waitFor(() => {
      expect(listReadsOf(ScheduledMaintenance).length).toBeGreaterThanOrEqual(
        2,
      );
    });
    expect(screen.queryByTestId("home-upcoming-maintenance")).toBeNull();
  });
});

describe("what is the project's, not any owner's", () => {
  test("Setup is listed for the whole project and left out while filtered", async () => {
    await renderHome();

    await waitFor(() => {
      expect(
        screen.getByTestId("home-attention-group-setup"),
      ).toBeInTheDocument();
    });

    cleanup();
    recorded = [];
    openWithOwners({ selectedOwnerKeys: [SRE], ownerOperator: "is" });

    await renderHome();

    await waitFor(() => {
      expect(setupSummaryMock).toHaveBeenCalledTimes(2);
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByTestId("home-attention-groups")).toBeInTheDocument();
    expect(screen.queryByTestId("home-attention-group-setup")).toBeNull();
  });

  test("the products' own open work has no owners: read for the project, not read while filtered", async () => {
    ProjectProducts.setAnswer(PROJECT_ID, {
      ...getEmptyProjectProductsAnswer(),
      usage: {
        [ProductKey.Exceptions]: ProductUsage.InUse,
        [ProductKey.Monitors]: ProductUsage.InUse,
      },
    });

    await renderHome();

    await waitFor(() => {
      expect(
        screen.getByTestId("home-attention-group-exceptions"),
      ).toHaveTextContent("ReferenceError");
    });
    // Read in Home's one request (#12726), for the whole project.
    expect(standIn.requests[0]!.signals).toEqual([
      HomeOverviewSignal.UnresolvedExceptions,
    ]);
    expect(standIn.requests[0]!.owners).toBeUndefined();
    expect(listReadsOf(TelemetryException).length).toBeGreaterThanOrEqual(1);

    cleanup();
    recorded = [];
    const sentBefore: number = standIn.requests.length;
    openWithOwners({ selectedOwnerKeys: [QUIET], ownerOperator: "is" });

    await renderHome();

    expect(screen.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "owners-clear",
    );

    // Filtered, Home's request names no signal, and nothing reads one.
    const filtered: Array<HomeOverviewRequestSeen> =
      standIn.requests.slice(sentBefore);

    expect(filtered.length).toBeGreaterThan(0);
    for (const request of filtered) {
      expect(request.owners).toBeDefined();
      expect(request.signals).toBeUndefined();
    }
    expect(listReadsOf(TelemetryException)).toHaveLength(0);
    expect(screen.queryByTestId("home-attention-group-exceptions")).toBeNull();
  });

  test("asked for them with a filter, Home's read still names no product's work, and sets none out to land later", async () => {
    const ownedBy: OwnedBy = new OwnedBy({
      match: OwnedByMatch.AnyOf,
      teamIds: [QUIET_TEAM_ID],
    });

    const load: HomeOverviewLoad = await fetchHomeOverview(
      new ObjectID(PROJECT_ID),
      [
        ProductKey.Exceptions,
        ProductKey.AIInsights,
        ProductKey.SecurityEvents,
        ProductKey.DataObservability,
      ],
      ownedBy,
    );

    expect(standIn.requests).toHaveLength(1);
    expect(standIn.requests[0]!.owners).toEqual(ownedBy.toJSON());
    expect(standIn.requests[0]!.signals).toBeUndefined();
    // No Data Observability read set out, and no signal left to land.
    expect(load.later).toEqual([]);
    expect(listReadsOf(TelemetryException)).toHaveLength(0);
    expect(load.data.unresolvedExceptions).toBeUndefined();
  });
});

describe("every way the chip matches", () => {
  test.each([
    [
      "Ada (a person): her alert, not her team's work",
      { selectedOwnerKeys: [ADA], ownerOperator: "is" },
      "1 issue needs attention",
      ["CPU above 90% on orders-db-1"],
      ["Ledger disk almost full", "Checkout API returning 503 errors"],
    ],
    [
      "Payments or SRE: each record of either, once",
      { selectedOwnerKeys: [PAYMENTS, SRE], ownerOperator: "is" },
      "2 active incidents",
      ["Checkout API returning 503 errors", "Card payments timing out"],
      ["Search results lagging"],
    ],
    [
      "not Payments: everything else, what nobody owns included",
      { selectedOwnerKeys: [PAYMENTS], ownerOperator: "is_not" },
      "2 active incidents",
      ["Checkout API returning 503 errors", "Search results lagging"],
      ["Card payments timing out"],
    ],
    [
      "nobody: what has no owner",
      { selectedOwnerKeys: [], ownerOperator: "is_empty" },
      "1 active incident",
      ["Search results lagging"],
      ["Checkout API returning 503 errors", "Card payments timing out"],
    ],
    [
      "anybody: what has an owner",
      { selectedOwnerKeys: [], ownerOperator: "is_not_empty" },
      "2 active incidents",
      ["Checkout API returning 503 errors", "Card payments timing out"],
      ["Search results lagging"],
    ],
  ] as Array<
    [string, Record<string, unknown>, string, Array<string>, Array<string>]
  >)(
    "%s",
    async (
      _case: string,
      facets: Record<string, unknown>,
      headline: string,
      listed: Array<string>,
      notListed: Array<string>,
    ) => {
      openWithOwners(facets);

      await renderHome();

      expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
        headline,
      );

      const list: HTMLElement = screen.getByTestId("home-attention-groups");

      for (const title of listed) {
        expect(list).toHaveTextContent(title);
      }
      for (const title of notListed) {
        expect(list).not.toHaveTextContent(title);
      }
      expect(screen.getByTestId("home-health-owner-scope")).toBeVisible();
    },
  );
});

describe("Clear all", () => {
  test("brings the whole project back and takes the filter off Home's address", async () => {
    openWithOwners({ selectedOwnerKeys: [SRE], ownerOperator: "is" });

    await renderHome();

    expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
      "1 active incident",
    );

    await act(async () => {
      fireEvent.click(screen.getByTestId("facet-filter-bar-clear-all"));
    });

    await waitFor(() => {
      expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
        "3 active incidents",
      );
    });
    expect(screen.queryByTestId("home-health-owner-scope")).toBeNull();
    expect(ownerFilterSent(lastListReadOf(Incident))).toBeUndefined();
    expect(standIn.requests[standIn.requests.length - 1]!.owners).toBe(
      undefined,
    );
    expect(address.get("home-facets")).toBeNull();
    expect(
      hrefOf("home-stat-active-incidents-tile").includes(
        "incidents-table-facets",
      ),
    ).toBe(false);
  });

  test("an older, filtered answer that lands late never replaces the project's", async () => {
    openWithOwners({ selectedOwnerKeys: [SRE], ownerOperator: "is" });
    isHoldingFilteredReads = true;

    await act(async () => {
      render(<Page />);
    });

    await waitFor(() => {
      expect(heldReads.length).toBeGreaterThan(0);
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("facet-filter-bar-clear-all"));
    });

    await waitFor(() => {
      expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
        "3 active incidents",
      );
    });

    // The SRE team's answer arrives after the project's.
    await act(async () => {
      releaseFilteredReads();
    });

    expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
      "3 active incidents",
    );
    expect(screen.getByTestId("home-stat-active-incidents")).toHaveTextContent(
      "3",
    );
  });
});

describe("who is offered the chip", () => {
  test("a project member and a viewer may filter every kind Home counts", () => {
    for (const role of [OWNER, VIEWER]) {
      grantedPermissions = role;
      expect(isHomeOwnerFilterRefused()).toBe(false);
    }
  });

  test("a role that may not read who owns an SLO is refused: one unfiltered number would count other teams' work", () => {
    grantedPermissions = READS_EVERY_KIND_BUT_NOT_SLO_OWNERS;
    expect(isHomeOwnerFilterRefused()).toBe(true);

    grantedPermissions = [
      ...READS_EVERY_KIND_BUT_NOT_SLO_OWNERS,
      Permission.ReadServiceLevelObjectiveOwnerUser,
      Permission.ReadServiceLevelObjectiveOwnerTeam,
    ];
    expect(isHomeOwnerFilterRefused()).toBe(false);
  });

  test("before the permissions are known, the chip is offered and the server decides", () => {
    grantedPermissions = [];
    expect(isHomeOwnerFilterRefused()).toBe(false);
  });

  test("a refused role sees no chip, and a link's filter is not applied", async () => {
    grantedPermissions = READS_EVERY_KIND_BUT_NOT_SLO_OWNERS;
    openWithOwners({ selectedOwnerKeys: [SRE], ownerOperator: "is" });

    await renderHome();

    expect(screen.queryByTestId("home-owner-filter")).toBeNull();
    for (const request of standIn.requests) {
      expect(request.owners).toBeUndefined();
    }
    for (const modelType of BATCH_KINDS) {
      expect(ownerFilterSent(lastListReadOf(modelType))).toBeUndefined();
    }
    expect(screen.getByTestId("home-health-headline")).toHaveTextContent(
      "3 active incidents",
    );
    expect(screen.queryByTestId("home-health-owner-scope")).toBeNull();
  });
});

describe("the filter the chip makes", () => {
  test("is what the lists send under owners, or nothing", () => {
    const ownedBy: OwnedBy = new OwnedBy({
      match: OwnedByMatch.AnyOf,
      teamIds: [SRE_TEAM_ID],
    });

    expect(getChosenOwnedBy({ [OWNED_BY_QUERY_KEY]: ownedBy })).toBe(ownedBy);
    expect(getChosenOwnedBy({})).toBeNull();
    expect(getChosenOwnedBy({ [OWNED_BY_QUERY_KEY]: "team" })).toBeNull();
    expect(getChosenOwnedBy({ labels: ownedBy })).toBeNull();
  });
});
