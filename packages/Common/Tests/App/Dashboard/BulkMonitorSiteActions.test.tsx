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
import * as React from "react";
import { FunctionComponent, ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * SEVERAL MONITORS PUT AT A SITE, AND FOUND BY IT (issue #22009).
 *
 * "Set Network Site" / "Clear Network Site" on a list of monitors is the
 * devices' Set Site over the monitors' own column; the runner and the
 * dialog are tested with the devices (UseBulkSiteAndRoleActions). Held
 * here is what is the monitors':
 *
 *   - the write is Monitor.siteId and nothing else, one monitor at a time:
 *     each move works the health of two sites out again;
 *   - a monitor already at the site picked is not written, and Clear writes
 *     only those at a site, as the row says it: by its column, or by the
 *     site read with it;
 *   - both are locked, with the reason, for whoever may not change where a
 *     monitor is.
 *
 * And the Network Site chip of the Monitors list: which query each of its
 * operators becomes, how its picker searches, and how a filter that was set
 * gets its sites' names back.
 */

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

const updateByIdMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const checkColumnUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/PermissionGate", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Utils/PermissionGate",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      checkColumnUpdate: (...args: Array<unknown>): unknown => {
        return checkColumnUpdateMock(...args);
      },
    },
  };
});

interface CapturedDialog {
  title: string;
  onSubmit: (data: Record<string, unknown>) => Promise<void>;
  formProps: { fields: Array<Record<string, unknown>> };
}

let dialog: CapturedDialog | null = null;

jest.mock("../../../UI/Components/FormModal/BasicFormModal", () => {
  return {
    __esModule: true,
    default: (props: CapturedDialog): React.ReactElement => {
      dialog = props;
      return <div data-testid="set-site-dialog">{props.title}</div>;
    },
  };
});

import useBulkMonitorSiteActions, {
  CLEAR_MONITOR_SITE_ACTION_TITLE,
  SET_MONITOR_SITE_ACTION_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/useBulkMonitorSiteActions";
import { MONITOR_SITE_FACET } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSiteFacet";
import { FilterChipDropdownOption } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import {
  BulkActionButtonSchema,
  BulkActionFailed,
  BulkActionOnClickProps,
  BulkActionUnchanged,
  ProgressInfo,
} from "../../../UI/Components/BulkUpdate/BulkUpdateForm";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import Includes from "../../../Types/BaseDatabase/Includes";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import Search from "../../../Types/BaseDatabase/Search";
import ObjectID from "../../../Types/ObjectID";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SHOP: string = "55555555-5555-4555-8555-555555555551";
const WAREHOUSE: string = "55555555-5555-4555-8555-555555555552";
const NOT_ALLOWED: string = "You need the Edit Monitor permission to do this.";

function monitorId(index: number): string {
  return `22222222-2222-4222-8222-${String(index).padStart(12, "0")}`;
}

function monitorAt(index: number, siteId?: string | undefined): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = monitorId(index);
  monitor.name = `Monitor ${index}`;
  if (siteId) {
    monitor.siteId = new ObjectID(siteId);
  }
  return monitor;
}

let actions: Array<BulkActionButtonSchema<Monitor>> = [];
let progress: ProgressInfo<Monitor> | null = null;

function drawActions(): void {
  const List: FunctionComponent = (): ReactElement => {
    const site: {
      bulkActions: Array<BulkActionButtonSchema<Monitor>>;
      modals: ReactElement;
    } = useBulkMonitorSiteActions();
    actions = site.bulkActions;
    return site.modals;
  };

  render(
    <MemoryRouter>
      <List />
    </MemoryRouter>,
  );
}

function action(title: string): BulkActionButtonSchema<Monitor> {
  const found: BulkActionButtonSchema<Monitor> | undefined = actions.find(
    (candidate: BulkActionButtonSchema<Monitor>): boolean => {
      return candidate.title === title;
    },
  );
  if (!found) {
    throw new Error(`There is no "${title}".`);
  }
  return found;
}

function runOn(items: Array<Monitor>): BulkActionOnClickProps<Monitor> {
  return {
    items: items,
    onProgressInfo: (info: ProgressInfo<Monitor>): void => {
      progress = info;
    },
    onBulkActionStart: (): void => {},
    onBulkActionEnd: (): void => {},
  };
}

async function setSite(items: Array<Monitor>, siteId: string): Promise<void> {
  await act(async (): Promise<void> => {
    await action(SET_MONITOR_SITE_ACTION_TITLE).onClick(runOn(items));
  });
  await act(async (): Promise<void> => {
    await dialog!.onSubmit({ relationId: siteId });
  });
}

// What was written, in order: "1 -> <site id or null>".
function writes(): Array<string> {
  return updateByIdMock.mock.calls.map((call: Array<unknown>): string => {
    const request: { id: ObjectID; data: Record<string, unknown> } =
      call[0] as { id: ObjectID; data: Record<string, unknown> };
    expect(Object.keys(request.data)).toEqual(["siteId"]);
    return `${Number(request.id.toString().slice(-12))} -> ${String(
      request.data["siteId"],
    )}`;
  });
}

beforeEach((): void => {
  dialog = null;
  actions = [];
  progress = null;
  updateByIdMock.mockReset();
  updateByIdMock.mockResolvedValue(undefined);
  getListMock.mockReset();
  checkColumnUpdateMock.mockReset();
  checkColumnUpdateMock.mockReturnValue({ isAllowed: true });
});

afterEach((): void => {
  cleanup();
});

describe("Set Network Site", () => {
  test("asks which site, from the project's own", async () => {
    drawActions();
    await act(async (): Promise<void> => {
      await action(SET_MONITOR_SITE_ACTION_TITLE).onClick(
        runOn([monitorAt(1)]),
      );
    });

    expect(screen.getByTestId("set-site-dialog")).toHaveTextContent(
      "Set Network Site",
    );
    expect(dialog!.formProps.fields).toHaveLength(1);
    expect(dialog!.formProps.fields[0]).toMatchObject({
      title: "Network Site",
      required: true,
      dropdownModal: { type: NetworkSite, labelField: "name" },
    });
  });

  test("writes the monitors' site, one at a time, and not the one that is there already", async () => {
    let inFlight: number = 0;
    let most: number = 0;
    updateByIdMock.mockImplementation(async (): Promise<void> => {
      inFlight += 1;
      most = Math.max(most, inFlight);
      await Promise.resolve();
      await Promise.resolve();
      inFlight -= 1;
    });

    drawActions();
    await setSite(
      [monitorAt(1), monitorAt(2, SHOP), monitorAt(3, WAREHOUSE), monitorAt(4)],
      SHOP,
    );

    expect(writes()).toEqual([`1 -> ${SHOP}`, `3 -> ${SHOP}`, `4 -> ${SHOP}`]);
    expect(most).toBe(1);
    expect(
      (progress!.unchanged || []).map(
        (entry: BulkActionUnchanged<Monitor>): string => {
          return `${entry.item.name}: ${String(entry.reason)}`;
        },
      ),
    ).toEqual(["Monitor 2: Already in this site."]);
  });

  test("a monitor the server refuses is named with the server's words, and the rest go on", async () => {
    updateByIdMock.mockImplementation(
      async (request: { id: ObjectID }): Promise<void> => {
        if (request.id.toString() === monitorId(1)) {
          throw new Error("This site does not exist in this project.");
        }
      },
    );

    drawActions();
    await setSite([monitorAt(1), monitorAt(2)], SHOP);

    expect(
      progress!.failed.map((entry: BulkActionFailed<Monitor>): string => {
        return `${entry.item.name}: ${String(entry.failedMessage)}`;
      }),
    ).toEqual(["Monitor 1: This site does not exist in this project."]);
    expect(
      progress!.successItems.map((item: Monitor): string => {
        return item.name || "";
      }),
    ).toEqual(["Monitor 2"]);
  });
});

describe("Clear Network Site", () => {
  test("is offered when a selected monitor is at a site, and counts only those", () => {
    drawActions();
    const clear: BulkActionButtonSchema<Monitor> = action(
      CLEAR_MONITOR_SITE_ACTION_TITLE,
    );

    expect(clear.isVisible!([monitorAt(1)])).toBe(false);

    const some: Array<Monitor> = [monitorAt(1), monitorAt(2, SHOP)];
    expect(clear.isVisible!(some)).toBe(true);
    expect(clear.confirmTitle!(some)).toBe("Remove 1 monitor from its site?");
    expect(clear.confirmMessage!(some)).toBe(
      "It stops counting toward its site's health, and goes on checking as before.",
    );
  });

  test("empties the site of those at one, however the row says it", async () => {
    // A list that read the site's name, and not the column beside it.
    const byRelation: Monitor = monitorAt(3);
    byRelation.site = new NetworkSite();
    byRelation.site._id = WAREHOUSE;

    drawActions();
    await act(async (): Promise<void> => {
      await action(CLEAR_MONITOR_SITE_ACTION_TITLE).onClick(
        runOn([monitorAt(1, SHOP), monitorAt(2), byRelation]),
      );
    });

    expect(writes()).toEqual(["1 -> null", "3 -> null"]);
    expect(
      (progress!.unchanged || []).map(
        (entry: BulkActionUnchanged<Monitor>): string => {
          return `${entry.item.name}: ${String(entry.reason)}`;
        },
      ),
    ).toEqual(["Monitor 2: Not in a site."]);
  });
});

describe("who may move a monitor", () => {
  test("both actions are asked for the monitor's own site column, and locked with the reason", () => {
    checkColumnUpdateMock.mockReturnValue({
      isAllowed: false,
      disabledReason: NOT_ALLOWED,
    });
    drawActions();

    expect(actions).toHaveLength(2);
    for (const each of actions) {
      expect(each.disabled).toBe(true);
      expect(each.tooltip).toBe(NOT_ALLOWED);
    }
    for (const call of checkColumnUpdateMock.mock.calls as Array<
      Array<unknown>
    >) {
      expect(call[0]).toBeInstanceOf(Monitor);
      expect(call[1]).toBe("siteId");
    }
  });

  test("stand together in Bulk Actions, and are plain for whoever may", () => {
    drawActions();

    expect(
      actions.map((each: BulkActionButtonSchema<Monitor>): unknown => {
        return [each.title, each.menuGroup, each.disabled];
      }),
    ).toEqual([
      ["Set Network Site", "site", undefined],
      ["Clear Network Site", "site", undefined],
    ]);
  });
});

describe("the Network Site chip of the Monitors list", () => {
  function site(id: string, name: string): NetworkSite {
    const row: NetworkSite = new NetworkSite();
    row._id = id;
    row.name = name;
    return row;
  }

  function sitesAskedFor(): Record<string, unknown> {
    expect(getListMock).toHaveBeenCalledTimes(1);
    const request: Record<string, unknown> = (
      getListMock.mock.calls[0] as Array<unknown>
    )[0] as Record<string, unknown>;
    expect(request["modelType"]).toBe(NetworkSite);
    return request;
  }

  test("filters by the sites picked, by all but them, by none and by any", () => {
    const query: (
      values: Array<string>,
      operator: "is" | "is_not" | "is_empty" | "is_not_empty",
    ) => unknown = (
      values: Array<string>,
      operator: "is" | "is_not" | "is_empty" | "is_not_empty",
    ): unknown => {
      return MONITOR_SITE_FACET.toQueryValue!(values, operator);
    };

    const is: Includes = query([SHOP, WAREHOUSE], "is") as Includes;
    expect(is).toBeInstanceOf(Includes);
    expect(is.values.map(String)).toEqual([SHOP, WAREHOUSE]);
    expect(query([], "is_empty")).toBeInstanceOf(IsNull);
    expect(query([], "is_not_empty")).toBeInstanceOf(NotNull);
    /*
     * "Is not the shop" is also a monitor at no site: SQL's own "not equal"
     * would leave those out.
     */
    expect(JSON.stringify(query([SHOP], "is_not"))).toMatch(/OrNull/i);
  });

  test("the picker searches the project's sites by name, on the server", async () => {
    getListMock.mockResolvedValue({
      data: [site(SHOP, "Store 42")],
      count: 1,
    });

    const options: Array<FilterChipDropdownOption> =
      await MONITOR_SITE_FACET.loadOptions!(PROJECT_ID, "  store ");

    expect(options).toEqual([{ value: SHOP, label: "Store 42" }]);
    const query: Record<string, unknown> = sitesAskedFor()["query"] as Record<
      string,
      unknown
    >;
    expect(query["projectId"]).toBe(PROJECT_ID);
    expect(query["name"]).toBeInstanceOf(Search);
    expect(String(query["name"])).toContain("store");
  });

  test("a filter that was set gets its sites' names back by their ids", async () => {
    getListMock.mockResolvedValue({
      data: [site(WAREHOUSE, "Warehouse North")],
      count: 1,
    });

    expect(
      await MONITOR_SITE_FACET.resolveOptions!(PROJECT_ID, [WAREHOUSE]),
    ).toEqual([{ value: WAREHOUSE, label: "Warehouse North" }]);
    const query: Record<string, unknown> = sitesAskedFor()["query"] as Record<
      string,
      unknown
    >;
    expect((query["_id"] as Includes).values.map(String)).toEqual([WAREHOUSE]);
  });

  test("nothing set asks nothing", async () => {
    expect(await MONITOR_SITE_FACET.resolveOptions!(PROJECT_ID, [])).toEqual(
      [],
    );
    expect(getListMock).not.toHaveBeenCalled();
  });
});
