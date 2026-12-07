import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  configure,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * #12431: AN ACTIVE QUEUE'S SAFETY NET.
 *
 * Active Incidents and Active Alerts read their page again every 20 seconds
 * (livePollIntervalInMs), on top of the live rows that read it again as the
 * records change (useLiveRows) - with each read's owners, 9 requests a
 * minute a tab, most of them of nothing that had changed. The poll is a
 * safety net now: every ACTIVE_QUEUE_POLL_INTERVAL_IN_MS, each tab's a
 * little apart from the others' (useVisibilityAwareInterval's jitter), none
 * while the tab is hidden, a catch-up when it is shown again after a whole
 * interval, none while the reader is at work on the rows. And the table
 * tells onFetchSuccess that such a read was its own, so the page's owners
 * hook can keep the owners it shows (useResourceOwners).
 */

// A real BaseModelTable is a lot of tree; see BaseModelTableAttributeColumns.
configure({ asyncUtilTimeout: 15000 });

jest.mock("../../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      isStarted: (): boolean => {
        return true;
      },
      listenToModelEvent: (): (() => void) => {
        return (): void => {};
      },
    },
  };
});

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return [];
      },
      getProjectPermissions: () => {
        return [];
      },
      getGlobalPermissions: () => {
        return [];
      },
    },
  };
});

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return true;
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined) => {
          return value;
        },
        translateValue: (value: unknown) => {
          return value;
        },
      };
    },
  };
});

import BaseModelTable, {
  BaseTableCallbacks,
  ComponentProps as BaseModelTableProps,
  ModelTableRead,
} from "../../../../UI/Components/ModelTable/BaseModelTable";
import { ACTIVE_QUEUE_POLL_INTERVAL_IN_MS } from "../../../../UI/Components/ModelTable/LiveRows";
import FieldType from "../../../../UI/Components/Types/FieldType";
import ProjectUtil from "../../../../UI/Utils/Project";
import Incident from "../../../../Models/DatabaseModels/Incident";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import ObjectID from "../../../../Types/ObjectID";
import { JSONObject } from "../../../../Types/JSON";
import UniqueNamesApi from "../../../../UI/Utils/UniqueNamesApi";

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";

const CHECKOUT: { _id: string; title: string } = {
  _id: "20000000-0000-4000-8000-000000000101",
  title: "Checkout API is returning 502 errors",
};

// Each tick lands within ±10% of the interval.
const EARLIEST_TICK_IN_MS: number = ACTIVE_QUEUE_POLL_INTERVAL_IN_MS * 0.9;
const LATEST_TICK_IN_MS: number = ACTIVE_QUEUE_POLL_INTERVAL_IN_MS * 1.1;

let listCalls: number = 0;
const onFetchSuccess: MockFunction = getJestMockFunction();

const makeProps: (options?: {
  livePollIntervalInMs?: number | undefined;
  isLive?: boolean | undefined;
}) => BaseModelTableProps<Incident> = (options?: {
  livePollIntervalInMs?: number | undefined;
  isLive?: boolean | undefined;
}): BaseModelTableProps<Incident> => {
  const callbacks: BaseTableCallbacks<Incident> = {
    deleteItem: async () => {
      return undefined;
    },
    getModelFromJSON: (item: JSONObject) => {
      return item as unknown as Incident;
    },
    getJSONFromModel: (item: Incident) => {
      return item as unknown as JSONObject;
    },
    addSlugToSelect: (select: unknown) => {
      return select;
    },
    getList: async (data: {
      limit: number;
      skip: number;
    }): Promise<ListResult<Incident>> => {
      listCalls += 1;

      return {
        data: [{ ...CHECKOUT }] as unknown as Array<Incident>,
        count: 1,
        skip: data.skip,
        limit: data.limit,
      };
    },
    toJSONArray: () => {
      return [];
    },
    updateById: async () => {
      return undefined;
    },
    showCreateEditModal: () => {
      return <></>;
    },
  } as unknown as BaseTableCallbacks<Incident>;

  return {
    modelType: Incident,
    id: "active-incidents-table",
    name: "Incidents",
    singularName: "Incident",
    pluralName: "Incidents",
    userPreferencesKey: "active-incidents-table",
    urlStateKey: "active-incidents-table",
    columns: [{ field: { title: true }, title: "Title", type: FieldType.Text }],
    filters: [],
    isDeleteable: false,
    isCreateable: false,
    isViewable: false,
    isEditable: false,
    callbacks: callbacks,
    cardProps: { title: "Active Incidents", description: "" },
    onFetchSuccess: onFetchSuccess,
    livePollIntervalInMs: options?.livePollIntervalInMs,
    ...(options?.isLive !== undefined ? { isLive: options.isLive } : {}),
  } as unknown as BaseModelTableProps<Incident>;
};

function setDocumentVisibility(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    value: state,
  });
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
  });
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function renderQueue(options?: {
  livePollIntervalInMs?: number | undefined;
  isLive?: boolean | undefined;
}): Promise<void> {
  render(<BaseModelTable<Incident> {...makeProps(options)} />);
  await screen.findByText(CHECKOUT.title);
  // The first read, and anything the first draw set going, have landed.
  await advance(0);
}

function reads(): Array<ModelTableRead> {
  return onFetchSuccess.mock.calls.map(
    (call: Array<unknown>): ModelTableRead => {
      return call[2] as ModelTableRead;
    },
  );
}

beforeEach(() => {
  jest.useFakeTimers();
  setDocumentVisibility("visible");
  listCalls = 0;
  onFetchSuccess.mockReset();
  jest.spyOn(UniqueNamesApi, "readSharedNames").mockResolvedValue({
    groups: [],
    createdAt: {},
  });
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
});

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
  setDocumentVisibility("visible");
});

describe("an active queue's safety net", () => {
  test("it is two minutes, not 20 seconds", () => {
    expect(ACTIVE_QUEUE_POLL_INTERVAL_IN_MS).toBe(120000);
  });

  test("the queue reads its page again once an interval, quietly, and tells onFetchSuccess the read was its own", async () => {
    await renderQueue({
      livePollIntervalInMs: ACTIVE_QUEUE_POLL_INTERVAL_IN_MS,
    });

    expect(listCalls).toBe(1);
    expect(reads()).toEqual([{ isBackground: false }]);
    expect(screen.getByText("Live")).toBeInTheDocument();

    // Not before the earliest a tick may land.
    await advance(EARLIEST_TICK_IN_MS - 1000);
    expect(listCalls).toBe(1);

    // By the latest: one read, the list's own.
    await advance(LATEST_TICK_IN_MS - EARLIEST_TICK_IN_MS + 2000);
    expect(listCalls).toBe(2);
    expect(reads()).toEqual([{ isBackground: false }, { isBackground: true }]);
    expect(screen.getByText(CHECKOUT.title)).toBeInTheDocument();

    // And the next one an interval on.
    await advance(LATEST_TICK_IN_MS);
    expect(listCalls).toBe(3);
  });

  test("hidden, it reads nothing; shown again after a whole interval, it reads at once", async () => {
    await renderQueue({
      livePollIntervalInMs: ACTIVE_QUEUE_POLL_INTERVAL_IN_MS,
    });

    setDocumentVisibility("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await advance(LATEST_TICK_IN_MS * 3);

    expect(listCalls).toBe(1);

    setDocumentVisibility("visible");
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await advance(0);

    expect(listCalls).toBe(2);
    expect(reads()[1]).toEqual({ isBackground: true });
  });

  test("a dialog open over the queue holds the read", async () => {
    await renderQueue({
      livePollIntervalInMs: ACTIVE_QUEUE_POLL_INTERVAL_IN_MS,
    });

    const dialog: HTMLDivElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.appendChild(dialog);

    await advance(LATEST_TICK_IN_MS * 2);
    expect(listCalls).toBe(1);

    dialog.remove();
    await advance(LATEST_TICK_IN_MS);
    expect(listCalls).toBe(2);
  });

  test("a list without a poll, or told to stay as loaded, reads nothing on its own and shows no Live pill", async () => {
    await renderQueue();
    await advance(LATEST_TICK_IN_MS * 3);

    expect(listCalls).toBe(1);
    expect(screen.queryByText("Live")).not.toBeInTheDocument();

    cleanup();
    listCalls = 0;

    await renderQueue({
      livePollIntervalInMs: ACTIVE_QUEUE_POLL_INTERVAL_IN_MS,
      isLive: false,
    });
    await advance(LATEST_TICK_IN_MS * 3);

    expect(listCalls).toBe(1);
    expect(screen.queryByText("Live")).not.toBeInTheDocument();
  });
});
