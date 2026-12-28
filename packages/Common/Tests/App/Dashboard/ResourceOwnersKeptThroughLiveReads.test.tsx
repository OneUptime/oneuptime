import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, renderHook, RenderHookResult } from "@testing-library/react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * #12431: A LIST'S OWN READS KEEP THE OWNERS ON SHOW.
 *
 * An incidents or alerts list keeps itself current - its rows read again as
 * its records change, and an active queue's every two minutes on top - and
 * read its rows' owners again with every read: two more requests, for
 * owners that had not changed. A read of the same rows that the reader did
 * not make now keeps the owners on show while they are younger than
 * OWNERS_KEPT_FOR_IN_MS; a read the reader makes reads them, and so do new
 * rows.
 */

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
  OWNERS_KEPT_FOR_IN_MS,
  UseResourceOwnersResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners";
import { ResourceOwnerEntry } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerEntry";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";

const CHECKOUT_ID: string = "20000000-0000-4000-8000-000000000101";
const STOREFRONT_ID: string = "20000000-0000-4000-8000-000000000102";
const LOGIN_ID: string = "20000000-0000-4000-8000-000000000103";

interface ListRequest {
  modelType: unknown;
  query: Record<string, unknown>;
}

// Who owns each incident on the server: a test changes it.
let ownerNames: Record<string, string> = {};
let failNextOwnerRead: boolean = false;
let heldOwnerReads: Array<() => void> = [];
let holdOwnerReads: boolean = false;

function incident(id: string): Incident {
  const row: Incident = new Incident();
  row._id = id;
  return row;
}

function ownerReads(): Array<ListRequest> {
  return getListMock.mock.calls.map((call: Array<unknown>): ListRequest => {
    return call[0] as ListRequest;
  });
}

type Owners = UseResourceOwnersResult<Incident>;

function renderOwners(): RenderHookResult<Owners, unknown> {
  return renderHook((): Owners => {
    return useResourceOwners<Incident>({
      ownerUserModelType: IncidentOwnerUser,
      ownerTeamModelType: IncidentOwnerTeam,
      resourceIdField: "incidentId",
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
  ownerNames = {
    [CHECKOUT_ID]: "Ada Lovelace",
    [STOREFRONT_ID]: "Grace Hopper",
    [LOGIN_ID]: "Alan Turing",
  };
  failNextOwnerRead = false;
  heldOwnerReads = [];
  holdOwnerReads = false;

  getListMock.mockImplementation(async (...args: Array<unknown>) => {
    const request: ListRequest = args[0] as ListRequest;
    const isUserRead: boolean = request.modelType === IncidentOwnerUser;
    // What the server holds when asked, not when the answer arrives.
    const asked: Record<string, string> = { ...ownerNames };
    const ids: Array<string> = (
      request.query["incidentId"] as { values: Array<string> }
    ).values;

    if (holdOwnerReads) {
      await new Promise<void>((resolve: () => void) => {
        heldOwnerReads.push(resolve);
      });
    }

    if (failNextOwnerRead) {
      throw new Error("The server could not be reached");
    }

    return {
      data: isUserRead
        ? ids.map((id: string) => {
            return { incidentId: id, user: { name: asked[id] } };
          })
        : [],
      count: isUserRead ? ids.length : 0,
    };
  });
});

afterEach(() => {
  getListMock.mockReset();
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("the owners of a list's rows", () => {
  test("a read the reader makes reads the rows' owners, from both owner tables, every time", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();

    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    expect(
      ownerReads().map((request: ListRequest): unknown => {
        return request.modelType;
      }),
    ).toEqual([IncidentOwnerUser, IncidentOwnerTeam]);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);

    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], false);
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    expect(ownerReads()).toHaveLength(6);
  });

  test("the list's own read of the same rows keeps the owners on show while they are younger than five minutes", async () => {
    expect(OWNERS_KEPT_FOR_IN_MS).toBe(5 * 60 * 1000);

    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);
    expect(ownerReads()).toHaveLength(2);

    // Two minutes on, the safety net's read; then a change heard, rows in another order.
    act(() => {
      jest.advanceTimersByTime(2 * 60 * 1000);
    });
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], true);
    await fetched(view, [STOREFRONT_ID, CHECKOUT_ID], true);

    expect(ownerReads()).toHaveLength(2);

    // Someone else takes the checkout incident: shown once the owners are old.
    ownerNames[CHECKOUT_ID] = "Katherine Johnson";
    act(() => {
      jest.advanceTimersByTime(OWNERS_KEPT_FOR_IN_MS - 2 * 60 * 1000 - 1);
    });
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], true);

    expect(ownerReads()).toHaveLength(2);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);

    act(() => {
      jest.advanceTimersByTime(1);
    });
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], true);

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Katherine Johnson"]);

    // Read again just now: kept again.
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID], true);
    expect(ownerReads()).toHaveLength(4);
  });

  test("the list's own read of other rows reads their owners", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();
    await fetched(view, [CHECKOUT_ID, STOREFRONT_ID]);

    // A new incident came in.
    await fetched(view, [LOGIN_ID, CHECKOUT_ID, STOREFRONT_ID], true);

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, LOGIN_ID)).toEqual(["Alan Turing"]);

    // One left the list.
    await fetched(view, [LOGIN_ID, CHECKOUT_ID], true);
    expect(ownerReads()).toHaveLength(6);

    await fetched(view, [LOGIN_ID, CHECKOUT_ID], true);
    expect(ownerReads()).toHaveLength(6);
  });

  test("owners that could not be read are read again by the list's next read", async () => {
    // The hook says so in the console: expected here.
    jest.spyOn(console, "error").mockImplementation(() => {});
    const view: RenderHookResult<Owners, unknown> = renderOwners();

    failNextOwnerRead = true;
    await fetched(view, [CHECKOUT_ID]);
    expect(ownerReads()).toHaveLength(2);
    expect(view.result.current.isLoadingOwners).toBe(false);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual([]);

    failNextOwnerRead = false;
    await fetched(view, [CHECKOUT_ID], true);

    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);
  });

  test("an earlier read that answers late does not cover a later one's owners", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();

    holdOwnerReads = true;
    await fetched(view, [CHECKOUT_ID]);
    const earlierRead: Array<() => void> = heldOwnerReads;
    heldOwnerReads = [];

    // The owners change, and the reader reads again: this read answers first.
    ownerNames[CHECKOUT_ID] = "Katherine Johnson";
    await fetched(view, [CHECKOUT_ID]);
    const laterRead: Array<() => void> = heldOwnerReads;

    await act(async () => {
      for (const release of laterRead) {
        release();
      }
    });
    await settle();
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Katherine Johnson"]);

    await act(async () => {
      for (const release of earlierRead) {
        release();
      }
    });
    await settle();

    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Katherine Johnson"]);
    expect(view.result.current.isLoadingOwners).toBe(false);
  });

  test("no rows: no owners, and a read still out does not bring them back", async () => {
    const view: RenderHookResult<Owners, unknown> = renderOwners();

    holdOwnerReads = true;
    await fetched(view, [CHECKOUT_ID]);
    expect(view.result.current.isLoadingOwners).toBe(true);

    await fetched(view, [], true);
    expect(view.result.current.isLoadingOwners).toBe(false);

    await act(async () => {
      for (const release of heldOwnerReads) {
        release();
      }
    });
    await settle();

    expect(view.result.current.ownersByResourceId).toEqual({});

    // The same row again is read again: nothing of it is on show.
    holdOwnerReads = false;
    await fetched(view, [CHECKOUT_ID], true);
    expect(ownerReads()).toHaveLength(4);
    expect(ownerNamesOn(view, CHECKOUT_ID)).toEqual(["Ada Lovelace"]);
  });
});
