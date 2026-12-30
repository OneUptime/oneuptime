import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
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
 * A LIST FILTERED BY WHO CREATED ITS RECORDS (#22020), on a real table: one
 * row of the Filter dialog, a chip once it is in use, on the page's address
 * and in a saved view. All of them hold what was picked - people and kinds
 * - under one key; only the reads of the list ask it of the two columns a
 * record keeps its creator in.
 */
configure({ asyncUtilTimeout: 15000 });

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
      getProfilePictureRoute: () => {
        return "/picture";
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

// The project's memberships and saved views, which are not the list's records.
const mockGetList: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return mockGetList(...args);
      },
      updateById: () => {
        return Promise.resolve({});
      },
    },
  };
});

import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import TableView from "../../../../Models/DatabaseModels/TableView";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import FilterGroups from "../../../../Types/BaseDatabase/FilterGroups";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNoneOrNull from "../../../../Types/BaseDatabase/IncludesNoneOrNull";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import Email from "../../../../Types/Email";
import GenericObject from "../../../../Types/GenericObject";
import { JSONObject } from "../../../../Types/JSON";
import Name from "../../../../Types/Name";
import ObjectID from "../../../../Types/ObjectID";
import BaseModelTable, {
  ComponentProps as BaseModelTableProps,
} from "../../../../UI/Components/ModelTable/BaseModelTable";
import FieldType from "../../../../UI/Components/Types/FieldType";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import RememberedFilters from "../../../../UI/Utils/RememberedFilters";
import TableFilterUrlState from "../../../../UI/Utils/TableFilterUrlState";

const PROJECT_ID: string = "00000000-0000-4000-8000-0000000000aa";
const TABLE_ID: string = "created-by-filter-table";
const FORM_ID: string = `${TABLE_ID}-filter-form`;
const VIEW_ID: string = "a1b2c3d4-0001-4000-8000-000000000001";
// No membership and no record names them.
const NOBODY_ID: string = "99999999-9999-4999-8999-999999999999";

type Person = { id: string; name: string; email: string };

const ADA: Person = {
  id: "11111111-1111-4111-8111-111111111111",
  name: "Ada Lovelace",
  email: "ada@example.com",
};
const GRACE: Person = {
  id: "22222222-2222-4222-8222-222222222222",
  name: "Grace Hopper",
  email: "grace@example.com",
};
// Left the project: no membership names them any more.
const KATHERINE: Person = {
  id: "33333333-3333-4333-8333-333333333333",
  name: "Katherine Johnson",
  email: "katherine@example.com",
};

const toUser: (person: Person) => User = (person: Person): User => {
  const user: User = new User();
  user._id = person.id;
  user.name = new Name(person.name);
  user.email = new Email(person.email);
  return user;
};

type Row = {
  name: string;
  createdByUserId: string | null;
  createdByActorType: string | null;
  person?: Person | undefined;
};

const byPerson: (name: string, person: Person) => Row = (
  name: string,
  person: Person,
): Row => {
  return {
    name: name,
    createdByUserId: person.id,
    createdByActorType: "User",
    person: person,
  };
};

const ROWS: Array<Row> = [
  byPerson("checkout-by-ada", ADA),
  byPerson("website-by-grace", GRACE),
  byPerson("webhook-by-katherine", KATHERINE),
  {
    name: "database-by-api-key",
    createdByUserId: null,
    createdByActorType: "ApiKey",
  },
  {
    name: "status-by-workflow",
    createdByUserId: null,
    createdByActorType: "Workflow",
  },
  {
    name: "legacy-not-recorded",
    createdByUserId: null,
    createdByActorType: null,
  },
];

type Read = {
  modelType: { new (): BaseModel };
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  limit: number;
  skip: number;
};

let reads: Array<Read> = [];

const meets: (row: Row, query: Record<string, unknown>) => boolean = (
  row: Row,
  query: Record<string, unknown>,
): boolean => {
  return Object.entries(query).every(
    ([key, condition]: [string, unknown]): boolean => {
      if (condition instanceof FilterGroups) {
        return condition.groups.some((group: GenericObject): boolean => {
          return meets(row, group as Record<string, unknown>);
        });
      }

      if (key === "createdByUser") {
        const name: string = Object.values(condition as GenericObject)
          .map(String)
          .join(" ");

        return Boolean(
          row.person?.name.toLowerCase().includes(name.toLowerCase()),
        );
      }

      if (!(key in row)) {
        throw new Error(`The list asked for a column no record has: ${key}`);
      }

      const value: string | null = row[key as "createdByUserId"];

      if (condition instanceof Includes) {
        return value !== null && condition.values.map(String).includes(value);
      }

      if (condition instanceof IncludesNoneOrNull) {
        return value === null || !condition.values.map(String).includes(value);
      }

      return value === String(condition);
    },
  );
};

// The records of the list, by the query as the server reads it.
const listReads: () => Array<Read> = (): Array<Read> => {
  return reads.filter((read: Read): boolean => {
    return read.limit > 1 && !("createdByUser" in read.query);
  });
};

const lastQuery: () => Record<string, unknown> = (): Record<
  string,
  unknown
> => {
  const all: Array<Read> = listReads();

  return all[all.length - 1]!.query;
};

const renderTable: (props?: Record<string, unknown>) => void = (
  props: Record<string, unknown> = {},
): void => {
  render(
    <BaseModelTable<Monitor>
      {...({
        modelType: Monitor,
        id: TABLE_ID,
        name: "Monitors",
        userPreferencesKey: TABLE_ID,
        cardProps: { title: "Monitors" },
        saveFilterProps: { tableId: TABLE_ID },
        columns: [
          { field: { name: true }, title: "Name", type: FieldType.Text },
        ],
        filters: [
          { field: { name: true }, title: "Name", type: FieldType.Text },
        ],
        isDeleteable: false,
        isCreateable: false,
        isViewable: false,
        isEditable: false,
        callbacks: {
          getModelFromJSON: (item: JSONObject) => {
            return item;
          },
          getJSONFromModel: (item: Monitor) => {
            return item;
          },
          addSlugToSelect: (select: unknown) => {
            return select;
          },
          getList: async (read: Read) => {
            reads.push(read);

            const found: Array<Row> = ROWS.filter((row: Row): boolean => {
              return meets(row, read.query);
            });

            return {
              data: found.map((row: Row): Monitor => {
                const monitor: Monitor = new Monitor();
                monitor._id = `aaaaaaaa-aaaa-4aaa-8aaa-${String(
                  ROWS.indexOf(row),
                ).padStart(12, "0")}`;
                monitor.name = row.name;

                if (row.person) {
                  Object.assign(monitor, { createdByUser: toUser(row.person) });
                }

                return monitor;
              }),
              count: found.length,
              skip: read.skip,
              limit: read.limit,
            };
          },
          toJSONArray: () => {
            return [];
          },
          showCreateEditModal: (): ReactElement => {
            return <></>;
          },
        },
        ...props,
      } as unknown as BaseModelTableProps<Monitor>)}
    />,
  );
};

const click: (element: HTMLElement) => Promise<void> = async (
  element: HTMLElement,
): Promise<void> => {
  await act(async () => {
    fireEvent.click(element);
  });
};

const shownRows: () => Array<string> = (): Array<string> => {
  return ROWS.map((row: Row): string => {
    return row.name;
  }).filter((name: string): boolean => {
    return screen.queryByText(name) !== null;
  });
};

const waitForShown: (names: Array<string>) => Promise<void> = async (
  names: Array<string>,
): Promise<void> => {
  await waitFor(() => {
    expect(shownRows()).toEqual(names);
  });
};

const dialogRows: () => Array<string> = (): Array<string> => {
  return Array.from(
    document.getElementById(FORM_ID)?.querySelectorAll("label") || [],
  ).map((label: Element): string => {
    return label.textContent || "";
  });
};

const openDialog: () => Promise<void> = async (): Promise<void> => {
  await click(await screen.findByTestId("model-table-filter-button"));
  await waitFor(() => {
    expect(dialogRows().length).toBeGreaterThan(0);
  });
};

const applyDialog: () => Promise<void> = async (): Promise<void> => {
  await click(screen.getByTestId("modal-footer-submit-button"));
  await waitFor(() => {
    expect(document.getElementById(FORM_ID)).toBeNull();
  });
};

const pickerInput: () => HTMLElement = (): HTMLElement => {
  return within(document.getElementById(FORM_ID)!).getByRole("combobox", {
    name: "Filter by Created By",
  });
};

const pick: (names: Array<string | RegExp>) => Promise<void> = async (
  names: Array<string | RegExp>,
): Promise<void> => {
  for (const name of names) {
    await act(async () => {
      fireEvent.focus(pickerInput());
    });
    await click(await screen.findByRole("option", { name: name }));
  }
};

const chips: () => Array<string> = (): Array<string> => {
  return screen
    .queryAllByTestId("applied-filter-chip")
    .map((chip: HTMLElement): string => {
      return (chip.textContent || "").trim();
    });
};

const addressed: () => unknown = (): unknown => {
  return TableFilterUrlState.read(TABLE_ID, "filter")?.["createdBy"];
};

const toMembership: (person: Person) => TeamMember = (
  person: Person,
): TeamMember => {
  const member: TeamMember = new TeamMember();
  member.user = toUser(person);
  return member;
};

let views: Array<TableView> = [];

beforeEach(() => {
  reads = [];
  views = [];
  window.localStorage.clear();
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/monitors`);
  TableFilterUrlState.resetClaimedKeys();
  mockGetList.mockReset();
  mockGetList.mockImplementation(async (read: Read): Promise<unknown> => {
    const ids: unknown = read.query["userId"];
    const data: Array<BaseModel> =
      read.modelType === TeamMember
        ? [ADA, GRACE]
            .filter((person: Person): boolean => {
              return (
                !(ids instanceof Includes) ||
                ids.values.map(String).includes(person.id)
              );
            })
            .map(toMembership)
        : read.modelType === TableView
          ? views
          : [];

    return { data: data, count: data.length, skip: 0, limit: read.limit };
  });
  jest.spyOn(PermissionGate, "canReadColumn").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the Filter dialog of a list of records", () => {
  test("ends with who created them, and shows no chip for it until it is used", async () => {
    renderTable();
    await waitForShown(
      ROWS.map((row: Row): string => {
        return row.name;
      }),
    );

    expect(chips()).toEqual([]);

    await openDialog();
    expect(dialogRows()).toEqual(["Name", "Created By"]);
  });

  test("offers what else creates records first, then the project's people", async () => {
    renderTable();
    await openDialog();
    await act(async () => {
      fireEvent.focus(pickerInput());
    });

    await screen.findByRole("option", { name: /Grace Hopper/ });
    expect(
      screen.getAllByRole("option").map((option: HTMLElement): string => {
        return (option.textContent || "").trim();
      }),
    ).toEqual([
      "OneUptime",
      "API key",
      "Workflow",
      "MCP client",
      "Master Admin",
      expect.stringContaining("Ada Lovelace"),
      expect.stringContaining("Grace Hopper"),
    ]);
  });

  test("a person and a kind together: the records of either, one chip, one key on the address", async () => {
    renderTable();
    await openDialog();
    await pick([/Ada Lovelace/, "API key"]);
    await applyDialog();

    await waitForShown(["checkout-by-ada", "database-by-api-key"]);
    await waitFor(() => {
      expect(chips()).toEqual(["Created By is any of: Ada Lovelace, API key"]);
    });
    expect(addressed()).toEqual([ADA.id, "ApiKey"]);
    // The server knows no column of that name: it is asked in the record's own.
    expect(lastQuery()).not.toHaveProperty("createdBy");
  });

  test("a person who left the project is found by name, on the records that name them", async () => {
    renderTable();
    await openDialog();
    await act(async () => {
      fireEvent.focus(pickerInput());
    });
    mockGetList.mockImplementation(async (read: Read): Promise<unknown> => {
      return { data: [], count: 0, skip: 0, limit: read.limit };
    });
    await act(async () => {
      fireEvent.change(pickerInput(), { target: { value: "kath" } });
    });
    await click(
      await screen.findByRole("option", { name: /Katherine Johnson/ }),
    );
    await applyDialog();

    await waitForShown(["webhook-by-katherine"]);
    await waitFor(() => {
      expect(chips()).toEqual(["Created By is Katherine Johnson"]);
    });
  });

  test("a chip taken away takes the filter away, from the address too", async () => {
    renderTable();
    await openDialog();
    await pick(["Workflow"]);
    await applyDialog();
    await waitForShown(["status-by-workflow"]);

    await click(screen.getByTestId("applied-filter-chip-remove"));

    await waitForShown(
      ROWS.map((row: Row): string => {
        return row.name;
      }),
    );
    expect(chips()).toEqual([]);
    expect(addressed()).toBeUndefined();
    expect(lastQuery()).toEqual({});
  });
});

describe("a link to a filtered list", () => {
  test("the first read asks for those records already, and the chip names the people", async () => {
    TableFilterUrlState.write(TABLE_ID, "filter", {
      createdBy: [GRACE.id, "Workflow"],
    });
    TableFilterUrlState.resetClaimedKeys();
    renderTable();

    await waitForShown(["website-by-grace", "status-by-workflow"]);
    expect(
      ROWS.filter((row: Row): boolean => {
        return meets(row, listReads()[0]!.query);
      }).map((row: Row): string => {
        return row.name;
      }),
    ).toEqual(["website-by-grace", "status-by-workflow"]);
    await waitFor(() => {
      expect(chips()).toEqual(["Created By is any of: Grace Hopper, Workflow"]);
    });
  });

  test("'is not' lists everything else, the records nobody recorded included", async () => {
    TableFilterUrlState.write(TABLE_ID, "filter", {
      createdBy: new IncludesNoneOrNull([ADA.id, "ApiKey"]),
    });
    TableFilterUrlState.resetClaimedKeys();
    renderTable();

    await waitForShown([
      "website-by-grace",
      "webhook-by-katherine",
      "status-by-workflow",
      "legacy-not-recorded",
    ]);
    await waitFor(() => {
      expect(chips()).toEqual(["Created By is none of: Ada Lovelace, API key"]);
    });

    // And the dialog opens on what the chip says.
    await openDialog();
    const form: HTMLElement = document.getElementById(FORM_ID)!;
    expect(within(form).getByText("is not")).toBeInTheDocument();
    expect(await within(form).findByText("Ada Lovelace")).toBeInTheDocument();
    expect(within(form).getByText("API key")).toBeInTheDocument();
  });

  test("beside a page's own condition on the list, both hold", async () => {
    TableFilterUrlState.write(TABLE_ID, "filter", {
      createdBy: [ADA.id, "ApiKey"],
    });
    TableFilterUrlState.resetClaimedKeys();
    renderTable({ query: { name: "checkout-by-ada" } });

    await waitForShown(["checkout-by-ada"]);
  });
});

/*
 * A list that opens with the filters its reader left another day (#16266)
 * takes out what they hold and is gone since: nobody asked for it today.
 */
describe("a list that opens as its reader left it", () => {
  const openRemembering: (createdBy: Array<string>) => void = (
    createdBy: Array<string>,
  ): void => {
    jest.spyOn(RememberedFilters, "isRestored").mockReturnValue(true);
    TableFilterUrlState.write(TABLE_ID, "filter", { createdBy: createdBy });
    TableFilterUrlState.resetClaimedKeys();
    renderTable();
  };

  test("someone none of whose records is left is taken out, and a kind stays", async () => {
    openRemembering([NOBODY_ID, "ApiKey"]);

    await waitFor(() => {
      expect(chips()).toEqual(["Created By is API key"]);
    });
    await waitForShown(["database-by-api-key"]);
    expect(addressed()).toEqual(["ApiKey"]);
  });

  test("someone who left the project stays: what they created is still there", async () => {
    openRemembering([KATHERINE.id]);

    await waitFor(() => {
      expect(chips()).toEqual(["Created By is Katherine Johnson"]);
    });
    await waitForShown(["webhook-by-katherine"]);
    expect(addressed()).toEqual([KATHERINE.id]);
  });

  test("whoever could not be looked up just now is not taken for gone", async () => {
    let isAsked: boolean = false;

    // Nor does a record of the list say who they are.
    mockGetList.mockImplementation(async (): Promise<unknown> => {
      isAsked = true;
      throw new Error("No connection");
    });
    openRemembering([NOBODY_ID, "ApiKey"]);

    await waitForShown(["database-by-api-key"]);
    await waitFor(() => {
      expect(isAsked).toBe(true);
    });
    await act(async () => {});
    expect(addressed()).toEqual([NOBODY_ID, "ApiKey"]);
    expect(lastQuery()).toHaveProperty("filterGroups");
  });
});

describe("a saved view of a filtered list", () => {
  const saveView: (query: JSONObject, columns?: JSONObject) => void = (
    query: JSONObject,
    columns?: JSONObject,
  ): void => {
    const view: TableView = new TableView();
    view.id = new ObjectID(VIEW_ID);
    view.name = "Made by machines";
    view.tableId = TABLE_ID;
    view.query = query as never;
    view.sort = { name: SortOrder.Ascending } as never;
    view.itemsOnPage = 10;
    if (columns) {
      view.columns = columns;
    }
    views = [view];
  };

  const pickView: () => Promise<void> = async (): Promise<void> => {
    await click(await screen.findByRole("button", { name: "Saved Views" }));
    await click(
      await screen.findByRole("menuitem", { name: "Made by machines" }),
    );
  };

  test("filters the list as it was saved, and stays the view it is", async () => {
    // As the server hands back what the table saved.
    saveView({ createdBy: ["ApiKey", "Workflow"] });
    renderTable();
    await pickView();

    await waitForShown(["database-by-api-key", "status-by-workflow"]);
    await waitFor(() => {
      expect(chips()).toEqual(["Created By is any of: API key, Workflow"]);
    });
    expect(lastQuery()).toEqual({
      createdByActorType: new Includes(["ApiKey", "Workflow"]),
    });
    expect(screen.queryByTestId("table-view-unsaved-changes")).toBeNull();
  });

  test("with the columns on: the list is read once, filtered, with who created each row", async () => {
    saveView(
      { createdBy: [ADA.id] },
      { order: ["name", "createdByUser", "createdAt"], hidden: [] },
    );
    renderTable();
    await waitForShown(
      ROWS.map((row: Row): string => {
        return row.name;
      }),
    );
    expect(listReads()).toHaveLength(1);
    expect(listReads()[0]!.select).not.toHaveProperty("createdByUser");

    await pickView();
    await waitForShown(["checkout-by-ada"]);
    expect(await screen.findByTestId("record-creator-name")).toHaveTextContent(
      ADA.name,
    );
    expect(
      screen.getAllByRole("columnheader").map((header: HTMLElement): string => {
        return (header.textContent || "").trim();
      }),
    ).toEqual(expect.arrayContaining(["Name", "Created By", "Created"]));

    expect(listReads()).toHaveLength(2);
    expect(lastQuery()).toEqual({ createdByUserId: new Includes([ADA.id]) });
    expect(listReads()[1]!.select).toHaveProperty("createdByUser");
  });
});

describe("a list that offers no such filter", () => {
  test("one outside a project: it has no people to offer", async () => {
    window.history.replaceState({}, "", "/admin/monitors");
    renderTable();
    await openDialog();

    expect(dialogRows()).toEqual(["Name"]);
  });

  test("one whose creator the reader may not read", async () => {
    jest.spyOn(PermissionGate, "hasPermissionSnapshot").mockReturnValue(true);
    jest
      .spyOn(PermissionGate, "canReadColumn")
      .mockImplementation((_model: unknown, column: string): boolean => {
        return column !== "createdByUserId";
      });
    renderTable();
    await openDialog();

    expect(dialogRows()).toEqual(["Name"]);
  });

  test("one about what someone created already, from when its page says so", async () => {
    renderTable({ query: { createdByUserId: ADA.id } });
    await waitForShown(["checkout-by-ada"]);
    await openDialog();

    expect(dialogRows()).toEqual(["Name"]);
  });

  test("a link made elsewhere cannot filter it: its key is dropped, never sent", async () => {
    window.history.replaceState({}, "", "/admin/monitors");
    TableFilterUrlState.write(TABLE_ID, "filter", { createdBy: ["ApiKey"] });
    TableFilterUrlState.resetClaimedKeys();
    renderTable();

    await waitForShown(
      ROWS.map((row: Row): string => {
        return row.name;
      }),
    );
    expect(chips()).toEqual([]);
    expect(listReads()[0]!.query).toEqual({});
  });
});
