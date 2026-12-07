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
  renderHook,
  RenderHookResult,
} from "@testing-library/react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * #12591: AN OWNER ADDED OR TAKEN OFF SHOWS ON AN OPEN LIST WITHIN SECONDS.
 *
 * Active Incidents and Active Alerts keep their rows current as their
 * records change, but an incident's owners are rows of their own tables,
 * which announced nothing: an owner someone else added or took off showed
 * once the owners on show were five minutes old (OWNERS_KEPT_FOR_IN_MS) and
 * the list read again - up to about six minutes on an idle queue. The four
 * owner tables of incidents and alerts now announce the rows created and
 * deleted in them, and the list reads its rows' owners again when one
 * concerns them:
 *
 *   - an owner taken off that is among those on show reads the owners
 *     again; one that is not reads nothing;
 *   - an owner added names only its own new row, not the incident it owns,
 *     so it reads the owners of the rows on show - unless a read of them
 *     that began after it has shown it already;
 *   - at once, then at most once every few seconds however many follow, and
 *     not while the tab is hidden (useLiveRefresh);
 *   - with nothing changing, nothing is read but the list's own reads.
 *
 * The app's live connection is faked where the hook asks for it
 * (LiveConnection): a test announces a change as the server delivers it.
 * The owner reads are stubbed at ModelAPI, against owners a test changes.
 */

interface Subscription {
  modelName: string;
  eventType: string;
  tenantId: string;
  onEvent: (modelId: unknown) => void;
  isStopped: boolean;
}

interface ListenRequest {
  modelType: { new (): { tableName: string } };
  eventType: string;
  tenantId: { toString: () => string };
}

interface OpenConnection {
  listenToModelEvent: (
    listen: ListenRequest,
    onEvent: (modelId: unknown) => void,
  ) => () => void;
}

const subscriptions: Array<Subscription> = [];
let isConnectionStarted: boolean = true;

jest.mock("../../../UI/Utils/LiveConnection", () => {
  const connection: OpenConnection = {
    listenToModelEvent: (
      listen: ListenRequest,
      onEvent: (modelId: unknown) => void,
    ): (() => void) => {
      const subscription: Subscription = {
        modelName: new listen.modelType().tableName,
        eventType: listen.eventType,
        tenantId: listen.tenantId.toString(),
        onEvent: onEvent,
        isStopped: false,
      };

      subscriptions.push(subscription);

      return (): void => {
        subscription.isStopped = true;
      };
    },
  };

  return {
    __esModule: true,
    getOpenLiveConnection: (): OpenConnection | null => {
      return isConnectionStarted ? connection : null;
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

const PROJECT_ID: string = "e6c4b9a0-1a2b-4c3d-8e5f-6a7b8c9d0e1f";

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: () => {
            return "e6c4b9a0-1a2b-4c3d-8e5f-6a7b8c9d0e1f";
          },
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return null;
      },
      isMasterAdmin: (): boolean => {
        return false;
      },
    },
  };
});

import useResourceOwners, {
  UseResourceOwnersOptions,
  UseResourceOwnersResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners";
import { ResourceOwnerEntry } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerEntry";
import { LIVE_ROWS_MIN_INTERVAL_IN_MS } from "../../../UI/Components/ModelTable/LiveRows";
import AlertOwnerTeam from "../../../Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "../../../Models/DatabaseModels/AlertOwnerUser";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";
import MonitorOwnerTeam from "../../../Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "../../../Models/DatabaseModels/MonitorOwnerUser";

const CHECKOUT_ID: string = "20000000-0000-4000-8000-000000000101";
const STOREFRONT_ID: string = "20000000-0000-4000-8000-000000000102";
// On the list's next page: not on show.
const BILLING_ID: string = "20000000-0000-4000-8000-000000000103";

// An owner row on the server: who owns which incident.
interface OwnerRow {
  _id: string;
  incidentId: string;
  name: string;
  isTeam?: boolean | undefined;
}

let ownerRows: Array<OwnerRow> = [];
let nextOwnerRowNumber: number = 1;
// Reads asked while this is set answer only once released (heldReads).
let holdReads: boolean = false;
let heldReads: Array<() => void> = [];

const ADA: string = "30000000-0000-4000-8000-000000000001";
const GRACE: string = "30000000-0000-4000-8000-000000000002";
const SRE_TEAM: string = "30000000-0000-4000-8000-000000000003";
const ALAN_ON_BILLING: string = "30000000-0000-4000-8000-000000000004";

interface ListRequest {
  modelType: unknown;
  query: Record<string, unknown>;
}

function ownerReads(): Array<ListRequest> {
  return getListMock.mock.calls.map((call: Array<unknown>): ListRequest => {
    return call[0] as ListRequest;
  });
}

function incident(id: string): Incident {
  const row: Incident = new Incident();
  row._id = id;
  return row;
}

// An owner added on the server: its row's id, as its event names it.
function addOwner(data: {
  incidentId: string;
  name: string;
  isTeam?: boolean;
}): string {
  const id: string = `40000000-0000-4000-8000-${String(nextOwnerRowNumber++).padStart(12, "0")}`;
  ownerRows.push({ _id: id, ...data });
  return id;
}

function removeOwner(ownerRowId: string): void {
  ownerRows = ownerRows.filter((row: OwnerRow): boolean => {
    return row._id !== ownerRowId;
  });
}

type Owners = UseResourceOwnersResult<Incident>;

function renderOwners(
  options?: Partial<UseResourceOwnersOptions>,
): RenderHookResult<Owners, unknown> {
  return renderHook((): Owners => {
    return useResourceOwners<Incident>({
      ownerUserModelType: IncidentOwnerUser,
      ownerTeamModelType: IncidentOwnerTeam,
      resourceIdField: "incidentId",
      ...options,
    });
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function fetched(
  view: RenderHookResult<Owners, unknown>,
  ids: Array<string>,
  isBackground?: boolean,
): Promise<void> {
  act(() => {
    view.result.current.onResourcesFetched(
      ids.map(incident),
      isBackground === undefined ? undefined : { isBackground: isBackground },
    );
  });
  await settle();
}

function active(): Array<Subscription> {
  return subscriptions.filter((subscription: Subscription): boolean => {
    return !subscription.isStopped;
  });
}

// A change as the server delivers it: to the subscriptions of its kind.
async function announce(
  modelType: { new (): BaseModel },
  eventType: "Create" | "Delete",
  modelId: string,
): Promise<void> {
  const tableName: string | null = new modelType().tableName;

  act(() => {
    for (const subscription of active()) {
      if (
        subscription.modelName === tableName &&
        subscription.eventType === eventType
      ) {
        subscription.onEvent(modelId);
      }
    }
  });
  await settle();
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
  await settle();
}

let visibility: DocumentVisibilityState = "visible";

function setVisibility(state: DocumentVisibilityState): void {
  visibility = state;
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

function ownerNamesOn(
  view: RenderHookResult<Owners, unknown>,
  id: string,
): Array<string> {
  return (view.result.current.ownersByResourceId[id] || []).map(
    (entry: ResourceOwnerEntry): string => {
      return entry.kind === "user"
        ? entry.user.name?.toString() || ""
        : entry.team.name?.toString() || "";
    },
  );
}

beforeEach(() => {
  jest.useFakeTimers();
  subscriptions.length = 0;
  isConnectionStarted = true;
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibility;
    },
  });

  nextOwnerRowNumber = 1;
  holdReads = false;
  heldReads = [];
  ownerRows = [
    { _id: ADA, incidentId: CHECKOUT_ID, name: "Ada Lovelace" },
    { _id: GRACE, incidentId: STOREFRONT_ID, name: "Grace Hopper" },
    { _id: SRE_TEAM, incidentId: STOREFRONT_ID, name: "SRE", isTeam: true },
    { _id: ALAN_ON_BILLING, incidentId: BILLING_ID, name: "Alan Turing" },
  ];

  getListMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: ListRequest = args[0] as ListRequest;
    const isTeamRead: boolean =
      request.modelType === IncidentOwnerTeam ||
      request.modelType === AlertOwnerTeam;
    const ids: Array<string> = (
      request.query["incidentId"] as { values: Array<string> }
    ).values;

    // What the server holds when asked, not when the answer arrives.
    const data: Array<Record<string, unknown>> = ownerRows
      .filter((row: OwnerRow): boolean => {
        return (
          Boolean(row.isTeam) === isTeamRead && ids.includes(row.incidentId)
        );
      })
      .map((row: OwnerRow): Record<string, unknown> => {
        return {
          _id: row._id,
          incidentId: row.incidentId,
          ...(isTeamRead
            ? { team: { name: row.name } }
            : { user: { name: row.name } }),
        };
      });

    if (holdReads) {
      await new Promise<void>((resolve: () => void) => {
        heldReads.push(resolve);
      });
    }

    return { data: data, count: data.length };
  });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("what a list of incidents listens for", () => {
  test("owners added and taken off, people and teams, in its project", () => {
    renderOwners();

    expect(
      active()
        .map((subscription: Subscription): string => {
          return `${subscription.modelName}:${subscription.eventType}:${subscription.tenantId}`;
        })
        .sort(),
    ).toEqual([
      `IncidentOwnerTeam:Create:${PROJECT_ID}`,
      `IncidentOwnerTeam:Delete:${PROJECT_ID}`,
      `IncidentOwnerUser:Create:${PROJECT_ID}`,
      `IncidentOwnerUser:Delete:${PROJECT_ID}`,
    ]);
  });

  test("a list of alerts listens for its owners the same way", () => {
    renderHook((): UseResourceOwnersResult<Incident> => {
      return useResourceOwners<Incident>({
        ownerUserModelType: AlertOwnerUser,
        ownerTeamModelType: AlertOwnerTeam,
        resourceIdField: "alertId",
      });
    });

    expect(
      active()
        .map((subscription: Subscription): string => {
          return `${subscription.modelName}:${subscription.eventType}`;
        })
        .sort(),
    ).toEqual([
      "AlertOwnerTeam:Create",
      "AlertOwnerTeam:Delete",
      "AlertOwnerUser:Create",
      "AlertOwnerUser:Delete",
    ]);
  });

  test("nothing, for owners whose tables announce nothing, a list without owners, or with no live connection", () => {
    renderOwners({
      ownerUserModelType: MonitorOwnerUser,
      ownerTeamModelType: MonitorOwnerTeam,
      resourceIdField: "monitorId",
    });
    renderOwners({ showOwnerFacet: false });

    isConnectionStarted = false;
    renderOwners();

    expect(subscriptions).toEqual([]);
  });

  test("once the list has gone, it listens no more", () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    expect(active()).toHaveLength(4);

    view.unmount();

    expect(active()).toEqual([]);
  });
});

describe("an owner taken off", () => {
  test("of a row on show: the owners are read again at once, and it is gone", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);
    expect(ownerReads()).toHaveLength(2);

    removeOwner(GRACE);
    await announce(IncidentOwnerUser, "Delete", GRACE);

    expect(ownerReads()).toHaveLength(4);
    expect(
      ownerReads()
        .slice(2)
        .map((request: ListRequest): unknown => {
          return request.query["incidentId"];
        }),
    ).toEqual([
      expect.objectContaining({ values: [CHECKOUT_ID, STOREFRONT_ID] }),
      expect.objectContaining({ values: [CHECKOUT_ID, STOREFRONT_ID] }),
    ]);
    expect(ownerNamesOn(view, STOREFRONT_ID)).toEqual(["SRE"]);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);
  });

  test("a team, named as the event names it, in any case", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [STOREFRONT_ID]);

    removeOwner(SRE_TEAM);
    await announce(IncidentOwnerTeam, "Delete", SRE_TEAM.toUpperCase());

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, STOREFRONT_ID)).toEqual(["Grace Hopper"]);
  });

  test("of a row not on show: nothing is read", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    removeOwner(ALAN_ON_BILLING);
    await announce(IncidentOwnerUser, "Delete", ALAN_ON_BILLING);
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 3);

    expect(ownerReads()).toHaveLength(2);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);
  });

  test("before any row is on show: nothing is read", async () => {
    renderOwners();

    await announce(IncidentOwnerUser, "Delete", ADA);
    await announce(IncidentOwnerUser, "Create", ADA);

    expect(ownerReads()).toEqual([]);
  });
});

describe("an owner added", () => {
  test("the owners of the rows on show are read again at once, and it shows", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    const katherine: string = addOwner({
      incidentId: CHECKOUT_ID,
      name: "Katherine Johnson",
    });
    await announce(IncidentOwnerUser, "Create", katherine);

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual([
      "Ada Lovelace",
      "Katherine Johnson",
    ]);

    // And taken off again: it is among those on show now.
    removeOwner(katherine);
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS);
    await announce(IncidentOwnerUser, "Delete", katherine);

    expect(ownerReads()).toHaveLength(6);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);
  });

  test("a burst - an owner added to many incidents at once - is two reads: at once, and once more for those after it began", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    for (let index: number = 0; index < 40; index++) {
      const added: string = addOwner({
        incidentId: index % 2 === 0 ? CHECKOUT_ID : BILLING_ID,
        name: `Responder ${index}`,
      });
      await announce(IncidentOwnerUser, "Create", added);
    }

    expect(ownerReads()).toHaveLength(4);

    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS);

    expect(ownerReads()).toHaveLength(6);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toHaveLength(21);

    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 3);
    expect(ownerReads()).toHaveLength(6);
  });
});

describe("when it reads", () => {
  test("an owner taken off while a read of the rows' owners is still out, whose answer may hold it: they are read again", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();

    holdReads = true;
    await fetched(view, [CHECKOUT_ID]);
    holdReads = false;
    expect(ownerReads()).toHaveLength(2);

    removeOwner(ADA);
    await announce(IncidentOwnerUser, "Delete", ADA);

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual([]);

    // The first read answers late, with Ada: it is not shown.
    await act(async () => {
      for (const release of heldReads) {
        release();
      }
    });
    await settle();

    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual([]);
  });

  test("a hidden tab reads nothing, and once when it is looked at again", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID]);

    setVisibility("hidden");
    removeOwner(ADA);
    await announce(IncidentOwnerUser, "Delete", ADA);
    await advance(LIVE_ROWS_MIN_INTERVAL_IN_MS * 2);

    expect(ownerReads()).toHaveLength(2);

    setVisibility("visible");
    await settle();

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual([]);
  });

  test("a read of the rows' owners that began after the change has shown it: the change reads nothing more", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID]);

    setVisibility("hidden");
    removeOwner(ADA);
    await announce(IncidentOwnerUser, "Delete", ADA);

    // The page is read while the tab is hidden: Refresh, or a new page.
    await fetched(view, [CHECKOUT_ID]);
    expect(ownerReads()).toHaveLength(4);

    setVisibility("visible");
    await settle();

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual([]);
  });

  test("with nothing changing, nothing is read but the list's own reads", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    // Two minutes of the safety net's reads of the same rows.
    await advance(2 * 60 * 1000);
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], true);
    await advance(2 * 60 * 1000);
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], true);

    expect(ownerReads()).toHaveLength(2);
  });
});
