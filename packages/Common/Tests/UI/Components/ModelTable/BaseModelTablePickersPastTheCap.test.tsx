import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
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

/*
 * Permissions and the signed-in user are stubbed to their permissive form,
 * as in BaseModelTableSearchLabels: who may read what is not the subject.
 */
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

import CappedListServer, {
  CappedListCall,
  namesSortingFirst,
} from "../../../App/Dashboard/CappedListServer";
import BaseModelTable, {
  BaseTableCallbacks,
  ComponentProps as BaseModelTableProps,
  TABLE_LABEL_SUGGESTIONS_SHOWN,
  getEntityFilterHeldValues,
  getEntityFilterWithout,
} from "../../../../UI/Components/ModelTable/BaseModelTable";
import RememberedFilters from "../../../../UI/Utils/RememberedFilters";
import TableFilterUrlState from "../../../../UI/Utils/TableFilterUrlState";
import Filter from "../../../../UI/Components/ModelFilter/Filter";
import FieldType from "../../../../UI/Components/Types/FieldType";
import Label from "../../../../Models/DatabaseModels/Label";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Team from "../../../../Models/DatabaseModels/Team";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesAll from "../../../../Types/BaseDatabase/IncludesAll";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../../Types/BaseDatabase/IncludesNoneOrNull";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import Search from "../../../../Types/BaseDatabase/Search";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A LIST'S "@LABEL" SUGGESTIONS AND ITS "FILTER BY …" FILTERS, PAST THE
 * PROJECT'S FIRST RECORDS (#10646).
 *
 *   - The search box's "@" read the first 200 labels by name once and
 *     suggested from them: a label past them was never suggested, and a
 *     label chip restored from a link that named one kept its raw id.
 *   - Each entity filter read its first 10,000 records unsorted - the
 *     newest kept - so an older one could not be picked, and a filter
 *     restored from a link showed blank; the Admin Dashboard's Project
 *     filter listed every project on the instance.
 *
 * Both search the server now, through the list's own reads (its callbacks),
 * and read what they hold by its id: a value deleted since reads "No longer
 * available", still narrows the list as it was saved, and can be taken
 * out. The list's reads are answered by a project faked whole
 * (CappedListServer).
 */

configure({ asyncUtilTimeout: 10000 });
jest.setTimeout(30000);

const LATE_LABEL_ID: string = "e0000000-0000-4000-8000-0000000000aa";
const DELETED_LABEL_ID: string = "e0000000-0000-4000-8000-0000000000dd";
const LATE_TEAM_ID: string = "f0000000-0000-4000-8000-0000000000aa";
const OTHER_LATE_TEAM_ID: string = "f0000000-0000-4000-8000-0000000000ab";
const DELETED_TEAM_ID: string = "f0000000-0000-4000-8000-0000000000dd";

// More than the "@" suggestions ever read, all named before "WB".
const LABELS_BEFORE_WB: number = 250;
const TEAMS_BEFORE_WB: number = LIMIT_PER_PROJECT + 50;

const LABELS_FILTER: Filter<Monitor> = {
  title: "Labels",
  type: FieldType.EntityArray,
  field: { labels: { name: true, color: true } },
  filterEntityType: Label,
  // The filter's own rule: the labels of the project's monitors' kind.
  filterQuery: { color: "#6366f1" },
  filterDropdownField: { label: "name", value: "_id" },
} as unknown as Filter<Monitor>;

const OWNER_TEAMS_FILTER: Filter<Monitor> = {
  title: "Owner Team",
  type: FieldType.EntityArray,
  field: { ownerTeams: { name: true } },
  filterEntityType: Team,
  filterQuery: {},
  filterDropdownField: { label: "name", value: "_id" },
} as unknown as Filter<Monitor>;

let server: CappedListServer;

beforeEach(() => {
  server = new CappedListServer();

  server.add(
    Label,
    namesSortingFirst(LABELS_BEFORE_WB).map(
      (name: string): Record<string, unknown> => {
        return {
          _id: ObjectID.generate().toString(),
          name: name,
          color: "#6366f1",
        };
      },
    ),
  );
  server.add(Label, [
    { _id: LATE_LABEL_ID, name: "WB1500KSK kiosks", color: "#6366f1" },
    // Another kind's label: the filter's own query never offers it.
    {
      _id: ObjectID.generate().toString(),
      name: "WB1500KSK other kind",
      color: "#22c55e",
    },
  ]);

  server.add(
    Team,
    namesSortingFirst(TEAMS_BEFORE_WB).map(
      (name: string): Record<string, unknown> => {
        return { _id: ObjectID.generate().toString(), name: name };
      },
    ),
  );
  server.add(Team, [
    { _id: LATE_TEAM_ID, name: "WB1500KSK on-site" },
    { _id: OTHER_LATE_TEAM_ID, name: "WB1500KSK remote" },
  ]);

  window.history.replaceState(window.history.state, "", "/dashboard/monitors");
  TableFilterUrlState.resetClaimedKeys();
  window.localStorage.clear();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

function makeProps(
  filters: Array<Filter<Monitor>>,
): BaseModelTableProps<Monitor> {
  const callbacks: BaseTableCallbacks<Monitor> = {
    deleteItem: async () => {
      return undefined;
    },
    getModelFromJSON: (item: JSONObject) => {
      return item as unknown as Monitor;
    },
    getJSONFromModel: (item: Monitor) => {
      return item as unknown as JSONObject;
    },
    addSlugToSelect: (select: unknown) => {
      return select;
    },
    // Every read of the list - its rows, its pickers - answered by the fake.
    getList: async (data: unknown): Promise<ListResult<Monitor>> => {
      return server.list(data as never) as unknown as ListResult<Monitor>;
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
  } as unknown as BaseTableCallbacks<Monitor>;

  return {
    modelType: Monitor,
    id: "monitors-table",
    name: "Monitors",
    singularName: "Monitor",
    pluralName: "Monitors",
    userPreferencesKey: "monitors-table",
    columns: [{ field: { name: true }, title: "Name", type: FieldType.Text }],
    filters: filters,
    cardProps: { title: "Monitors", description: "All monitors" },
    isDeleteable: false,
    isCreateable: false,
    isViewable: false,
    isEditable: false,
    callbacks: callbacks,
    searchableFields: ["name"] as Array<keyof Monitor>,
  } as unknown as BaseModelTableProps<Monitor>;
}

function renderTable(filters: Array<Filter<Monitor>>): void {
  render(<BaseModelTable<Monitor> {...makeProps(filters)} />);
}

// The list's reads of its rows, newest last.
function rowReads(): Array<CappedListCall> {
  return server.callsFor(Monitor);
}

function lastRowQuery(): Record<string, unknown> {
  return rowReads()[rowReads().length - 1]!.query;
}

// What the applied filters' chips say, joined.
function appliedChips(): string {
  return screen
    .queryAllByTestId("applied-filter-chip")
    .map((chip: HTMLElement): string => {
      return chip.textContent || "";
    })
    .join(" | ");
}

function labelChips(): Array<HTMLElement> {
  return screen.queryAllByTestId("table-search-label-chip");
}

describe('the search box\'s "@" label suggestions', () => {
  async function typeInSearch(text: string): Promise<void> {
    const open: HTMLElement = await screen.findByRole("button", {
      name: "Open search",
    });

    await act(async () => {
      fireEvent.click(open);
    });

    const input: HTMLElement =
      await screen.findByPlaceholderText(/try @ for labels/);

    await act(async () => {
      fireEvent.focus(input);
      fireEvent.change(input, { target: { value: text } });
    });
  }

  test("suggests a label past the first 200 by name, searched on the server within the filter's own rule", async () => {
    renderTable([LABELS_FILTER]);

    await typeInSearch("@WB1500");

    expect(await screen.findByText("WB1500KSK kiosks")).toBeVisible();
    // Another kind's label is never suggested: the filter's rule is kept.
    expect(screen.queryByText("WB1500KSK other kind")).toBeNull();

    const searches: Array<CappedListCall> = server
      .callsFor(Label)
      .filter((call: CappedListCall): boolean => {
        return call.query["name"] instanceof Search;
      });

    expect(
      (
        searches[searches.length - 1]!.query["name"] as Search<string>
      ).toString(),
    ).toBe("WB1500");
    expect(searches[searches.length - 1]!.query["color"]).toBe("#6366f1");

    // A page of suggestions, never the first 200 by name.
    for (const call of server.callsFor(Label)) {
      expect(call.limit).toBeLessThanOrEqual(TABLE_LABEL_SUGGESTIONS_SHOWN);
    }
  });

  test("picking a suggestion narrows the list by it", async () => {
    renderTable([LABELS_FILTER]);

    await typeInSearch("@WB1500");

    const suggestion: HTMLElement = await screen.findByText("WB1500KSK kiosks");

    await act(async () => {
      fireEvent.click(suggestion);
    });

    await waitFor(() => {
      expect(lastRowQuery()["labels"]).toBeInstanceOf(Includes);
    });
    expect((lastRowQuery()["labels"] as Includes).values).toEqual([
      LATE_LABEL_ID,
    ]);
  });
});

describe("label chips restored from a link", () => {
  test("are named by their ids, past the first 200, and a deleted one reads No longer available until it is taken out", async () => {
    TableFilterUrlState.write("monitors-table", "view", {
      labels: [LATE_LABEL_ID, DELETED_LABEL_ID],
    });

    renderTable([LABELS_FILTER]);

    await waitFor(() => {
      expect(
        labelChips().map((chip: HTMLElement): string => {
          return chip.textContent || "";
        }),
      ).toEqual(["WB1500KSK kiosks", "No longer available"]);
    });

    expect(labelChips()[1]!).toHaveAttribute("data-not-found", "true");

    // Read by their ids: never the project's labels whole.
    for (const call of server.callsFor(Label)) {
      expect(call.query["_id"]).toBeInstanceOf(Includes);
    }

    // The one gone still narrows the list, as the link was saved.
    expect((lastRowQuery()["labels"] as Includes).values).toEqual([
      LATE_LABEL_ID,
      DELETED_LABEL_ID,
    ]);

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: "Remove No longer available" }),
      );
    });

    await waitFor(() => {
      expect((lastRowQuery()["labels"] as Includes).values).toEqual([
        LATE_LABEL_ID,
      ]);
    });

    await waitFor(() => {
      expect(TableFilterUrlState.read("monitors-table", "view")).toEqual({
        labels: [LATE_LABEL_ID],
      });
    });
  });
});

describe("an entity filter restored from a link", () => {
  test("names a team past the 10,000th by its id, says No longer available for one deleted since, and keeps both", async () => {
    TableFilterUrlState.write("monitors-table", "filter", {
      ownerTeams: [LATE_TEAM_ID, DELETED_TEAM_ID],
    });

    renderTable([OWNER_TEAMS_FILTER]);

    await waitFor(() => {
      expect(appliedChips()).toMatch(
        /Owner Team is any of: WB1500KSK on-site, No longer available/,
      );
    });

    // Read by their ids: never the filter's first 10,000 records.
    for (const call of server.callsFor(Team)) {
      expect(call.query["_id"]).toBeInstanceOf(Includes);
      expect(call.limit).toBeLessThan(LIMIT_PER_PROJECT);
    }

    // The filter is applied as it was saved, the deleted team with it.
    expect(TableFilterUrlState.read("monitors-table", "filter")).toEqual({
      ownerTeams: [LATE_TEAM_ID, DELETED_TEAM_ID],
    });
  });

  test("its picker in the filter form searches the server, finds a team past the 10,000th and names it once picked", async () => {
    renderTable([OWNER_TEAMS_FILTER]);

    fireEvent.click(await screen.findByTestId("model-table-filter-button"));

    const picker: HTMLElement = await screen.findByPlaceholderText(
      "Filter by Owner Team",
    );

    // Opening the form read no team.
    expect(server.callsFor(Team)).toHaveLength(0);

    await act(async () => {
      fireEvent.focus(picker);
      fireEvent.change(picker, { target: { value: "WB1500KSK" } });
    });

    const option: HTMLElement = await screen.findByRole("option", {
      name: /WB1500KSK remote/,
    });

    for (const call of server.callsFor(Team)) {
      expect(call.limit).toBeLessThanOrEqual(50);
    }

    await act(async () => {
      fireEvent.click(option);
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    // Applied, the pick narrows the list and its chip names it.
    await waitFor(() => {
      expect(appliedChips()).toMatch(/Owner Team is WB1500KSK remote/);
    });
    expect(TableFilterUrlState.read("monitors-table", "filter")).toEqual({
      ownerTeams: [OTHER_LATE_TEAM_ID],
    });
  });
});

/*
 * A FILTER THAT SEARCHES THE SERVER, WITH CHOICES OF ITS OWN BESIDE ITS
 * SEARCH (#10764).
 *
 * A telemetry list's Service filter is a list of values (any of several,
 * no operator), its choices records of the project's database searched on
 * the server, and one choice no record holds: "Unknown Service", the
 * telemetry that named no service. The options a filter is handed are
 * offered beside its search, always, and name a value of theirs the filter
 * holds - never read by its id (it would read as gone). A filter that
 * marks archived records reads each one's archive switch.
 */
/*
 * A list that opened with the filters its reader left another day (#16266):
 * what a link holds is kept for its reader to see, but nobody asked today
 * for a team that is gone, and it would hide what there is.
 */
describe("an entity filter the list remembered from another day", () => {
  let remembered: Array<unknown> = [];

  beforeEach(() => {
    remembered = [];
    jest.spyOn(RememberedFilters, "isRestored").mockReturnValue(true);
    jest
      .spyOn(RememberedFilters, "remember")
      .mockImplementation((listKey: string | undefined): void => {
        remembered.push(TableFilterUrlState.read(listKey!, "filter"));
      });
  });

  function openRemembering(teamIds: Array<string>): void {
    TableFilterUrlState.write("monitors-table", "filter", {
      ownerTeams: teamIds,
    });
    renderTable([OWNER_TEAMS_FILTER]);
  }

  test("a team deleted since is taken out, and the rest is remembered from now on", async () => {
    openRemembering([LATE_TEAM_ID, DELETED_TEAM_ID]);

    await waitFor(() => {
      expect(appliedChips()).toBe("Owner Team is WB1500KSK on-site");
    });
    await waitFor(() => {
      expect((lastRowQuery()["ownerTeams"] as Includes).values).toEqual([
        LATE_TEAM_ID,
      ]);
    });
    expect(remembered).toEqual([{ ownerTeams: [LATE_TEAM_ID] }]);
  });

  test("with none of its teams left, the filter is gone and the whole list is there", async () => {
    openRemembering([DELETED_TEAM_ID]);

    await waitFor(() => {
      expect(appliedChips()).toBe("");
    });
    await waitFor(() => {
      expect(lastRowQuery()["ownerTeams"]).toBeUndefined();
    });
    expect(remembered).toEqual([null]);
  });

  test("a read that fails takes nothing out", async () => {
    type List = CappedListServer["list"];

    const list: List = server.list.bind(server);
    let isAsked: boolean = false;
    jest
      .spyOn(server, "list")
      .mockImplementation((options: Parameters<List>[0]): ReturnType<List> => {
        if (options.modelType === Team) {
          isAsked = true;
          throw new Error("No connection");
        }

        return list(options);
      });

    openRemembering([LATE_TEAM_ID, DELETED_TEAM_ID]);

    await waitFor(() => {
      expect(isAsked).toBe(true);
    });
    await act(async () => {});

    expect((lastRowQuery()["ownerTeams"] as Includes).values).toEqual([
      LATE_TEAM_ID,
      DELETED_TEAM_ID,
    ]);
    expect(remembered).toEqual([]);
  });

  type HeldFilter =
    | Includes
    | IncludesAll
    | IncludesNone
    | IncludesNoneOrNull
    | Array<string>;

  const HELD: Array<[string, HeldFilter]> = [
    ["any of", new Includes([LATE_TEAM_ID, DELETED_TEAM_ID])],
    ["all of", new IncludesAll([LATE_TEAM_ID, DELETED_TEAM_ID])],
    ["none of", new IncludesNone([LATE_TEAM_ID, DELETED_TEAM_ID])],
    [
      "none of, or empty",
      new IncludesNoneOrNull([LATE_TEAM_ID, DELETED_TEAM_ID]),
    ],
    ["a plain list", [LATE_TEAM_ID, DELETED_TEAM_ID]],
  ];

  test.each(HELD)(
    "%s: the same filter, without what is gone",
    (_name: string, held: HeldFilter) => {
      const left: HeldFilter = getEntityFilterWithout(held, [
        DELETED_TEAM_ID,
      ]) as HeldFilter;

      expect(left.constructor).toBe(held.constructor);
      expect(getEntityFilterHeldValues(left)).toEqual([LATE_TEAM_ID]);
      expect(
        getEntityFilterWithout(held, [LATE_TEAM_ID, DELETED_TEAM_ID]),
      ).toBeUndefined();
    },
  );
});

describe("a filter that searches the server, with choices of its own", () => {
  const STAND_IN_ID: string = "f0000000-0000-4000-8000-0000000000ee";
  const ARCHIVED_TEAM_ID: string = "f0000000-0000-4000-8000-0000000000ac";

  const STAND_IN_OPTION: {
    value: string;
    label: string;
    isUserContent: boolean;
  } = {
    value: STAND_IN_ID,
    label: "Unknown Service",
    isUserContent: false,
  };

  const TEAM_PICK_FILTER: Filter<Monitor> = {
    title: "Owner Team",
    type: FieldType.MultiSelectDropdown,
    field: { ownerTeams: { name: true } },
    filterEntityType: Team,
    filterQuery: {},
    filterDropdownField: { label: "name", value: "_id" },
    filterDropdownOptions: [STAND_IN_OPTION],
    marksArchivedRecords: true,
  } as unknown as Filter<Monitor>;

  beforeEach(() => {
    server.add(Team, [
      { _id: ARCHIVED_TEAM_ID, name: "WB1500KSK retired", isArchived: true },
    ]);
  });

  async function openFilterForm(): Promise<HTMLElement> {
    fireEvent.click(await screen.findByTestId("model-table-filter-button"));

    return await screen.findByRole("combobox", {
      name: "Filter by Owner Team",
    });
  }

  function hasOperatorPicker(picker: HTMLElement): boolean {
    return Boolean(
      (picker.closest("div.grid") as HTMLElement).querySelector(
        '[id^="operator-selector-trigger-"]',
      ),
    );
  }

  test("restored from a link: a record past the 10,000th named by its id, its own choice by itself, and both applied", async () => {
    TableFilterUrlState.write("monitors-table", "filter", {
      ownerTeams: [LATE_TEAM_ID, STAND_IN_ID],
    });

    renderTable([TEAM_PICK_FILTER]);

    await waitFor(() => {
      expect(appliedChips()).toMatch(
        /Owner Team is any of: WB1500KSK on-site, Unknown Service/,
      );
    });

    /*
     * Read by their ids, its own choice never. A team has no archive
     * switch, so though the filter says it marks archived records, the
     * switch is never asked for: the server refuses a read that selects a
     * column the table does not have, and the held team would go unnamed
     * (#11561).
     */
    const reads: Array<CappedListCall> = server
      .callsFor(Team)
      .filter((call: CappedListCall): boolean => {
        return call.query["_id"] instanceof Includes;
      });

    expect(reads).toHaveLength(1);
    expect(
      (reads[0]!.query["_id"] as Includes).values.map(
        (value: unknown): string => {
          return String(value).toLowerCase();
        },
      ),
    ).toEqual([LATE_TEAM_ID]);
    expect(new Team().hasColumn("isArchived")).toBe(false);
    expect(reads[0]!.select["isArchived"]).toBeUndefined();

    expect((lastRowQuery()["ownerTeams"] as Includes).values).toEqual([
      LATE_TEAM_ID,
      STAND_IN_ID,
    ]);
  });

  test("its picker has no operator, offers its own choice beside the search, marks an archived record, and holds what is picked as a list of values", async () => {
    renderTable([TEAM_PICK_FILTER]);

    const picker: HTMLElement = await openFilterForm();

    expect(hasOperatorPicker(picker)).toBe(false);

    await act(async () => {
      fireEvent.focus(picker);
    });

    expect((await screen.findAllByRole("option"))[0]!).toHaveTextContent(
      "Unknown Service",
    );

    await act(async () => {
      fireEvent.change(picker, { target: { value: "WB1500KSK" } });
    });

    await waitFor(() => {
      expect(
        screen.queryAllByRole("option").map((option: HTMLElement): string => {
          return option.textContent || "";
        }),
      ).toEqual([
        "WB1500KSK on-site",
        "WB1500KSK remote",
        "WB1500KSK retiredArchived",
      ]);
    });

    await act(async () => {
      fireEvent.click(screen.getByRole("option", { name: /WB1500KSK remote/ }));
    });

    await act(async () => {
      fireEvent.focus(picker);
      fireEvent.change(picker, { target: { value: "Unknown" } });
    });

    const standIn: HTMLElement = await screen.findByRole("option", {
      name: /Unknown Service/,
    });

    await act(async () => {
      fireEvent.click(standIn);
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect((lastRowQuery()["ownerTeams"] as Includes).values).toEqual([
        OTHER_LATE_TEAM_ID,
        STAND_IN_ID,
      ]);
    });
    expect(TableFilterUrlState.read("monitors-table", "filter")).toEqual({
      ownerTeams: [OTHER_LATE_TEAM_ID, STAND_IN_ID],
    });
  });

  test("an entity filter handed choices of its own keeps its operators and offers them too", async () => {
    renderTable([
      {
        ...OWNER_TEAMS_FILTER,
        filterDropdownOptions: [STAND_IN_OPTION],
      } as unknown as Filter<Monitor>,
    ]);

    const picker: HTMLElement = await openFilterForm();

    expect(hasOperatorPicker(picker)).toBe(true);

    await act(async () => {
      fireEvent.focus(picker);
    });

    expect((await screen.findAllByRole("option"))[0]!).toHaveTextContent(
      "Unknown Service",
    );
  });
});
