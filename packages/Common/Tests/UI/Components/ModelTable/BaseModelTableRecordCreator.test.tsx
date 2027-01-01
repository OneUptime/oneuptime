// UX rule: Docs/ux/README.md#lists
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

/*
 * WHO CREATED EACH RECORD, IN ANY LIST OF RECORDS (#22020): two columns the
 * shared table offers beside a list's own, off until someone switches them
 * on, and read only while they are shown. Every test drives a real
 * BaseModelTable over a list API that answers, as the server does, only what
 * it was asked for.
 */
configure({ asyncUtilTimeout: 15000 });

let mockIsMasterAdmin: boolean = true;
let mockCanReadColumn: (column: string) => boolean = (): boolean => {
  return true;
};

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return mockIsMasterAdmin;
      },
      getUserId: () => {
        return null;
      },
      getProfilePictureRoute: (userId: { toString: () => string }) => {
        return `/picture/${userId.toString()}`;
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

import ApiKey from "../../../../Models/DatabaseModels/ApiKey";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import KubernetesResource from "../../../../Models/DatabaseModels/KubernetesResource";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Workflow from "../../../../Models/DatabaseModels/Workflow";
import Includes from "../../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import IconProp from "../../../../Types/Icon/IconProp";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import OneUptimeDate from "../../../../Types/Date";
import { ButtonStyleType } from "../../../../UI/Components/Button/Button";
import BaseModelTable, {
  ComponentProps as BaseModelTableProps,
} from "../../../../UI/Components/ModelTable/BaseModelTable";
import { TABLE_FOLDED_VALUE_TEST_ID } from "../../../../UI/Components/Table/TableFoldedValues";
import { forgetRememberedTableFits } from "../../../../UI/Components/Table/useTableFit";
import FieldType from "../../../../UI/Components/Types/FieldType";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import TableColumnsToCsv from "../../../../UI/Utils/TableColumnsToCsv";
import UserPreferences, {
  UserPreferenceType,
} from "../../../../Utils/UserPreferences";

const PREFS_KEY: string = "record-creator-table";

const ADA: string = "11111111-1111-4111-8111-111111111111";
const GRACE: string = "22222222-2222-4222-8222-222222222222";
const GONE: string = "33333333-3333-4333-8333-333333333333";
const TERRAFORM_KEY: string = "44444444-4444-4444-8444-444444444444";
const ONBOARDING: string = "55555555-5555-4555-8555-555555555555";

const ID: (index: number) => string = (index: number): string => {
  return `aaaaaaaa-aaaa-4aaa-8aaa-${index.toString().padStart(12, "0")}`;
};

const adaUser: JSONObject = {
  _id: ADA,
  name: "Ada Lovelace",
  email: "ada@example.com",
  profilePictureId: null,
};

const graceUser: JSONObject = {
  _id: GRACE,
  name: "",
  email: "grace@example.com",
  profilePictureId: null,
};

// One record for each way a record is created, newest first.
const ROWS: Array<JSONObject> = [
  {
    _id: ID(1),
    name: "by-a-person",
    createdAt: "2026-09-30T13:25:13.000Z",
    createdByActorType: "User",
    createdByUser: adaUser,
  },
  {
    _id: ID(2),
    name: "by-someone-without-a-name",
    createdAt: "2026-09-29T13:25:13.000Z",
    createdByActorType: "User",
    createdByUser: graceUser,
  },
  {
    _id: ID(3),
    name: "by-someone-deleted-since",
    createdAt: "2026-09-28T13:25:13.000Z",
    createdByActorType: "User",
    createdByUserId: GONE,
    createdByUser: null,
  },
  {
    _id: ID(4),
    name: "by-an-api-key",
    createdAt: "2026-09-27T13:25:13.000Z",
    createdByActorType: "ApiKey",
    createdByActorId: TERRAFORM_KEY,
  },
  {
    _id: ID(5),
    name: "by-a-workflow",
    createdAt: "2026-09-26T13:25:13.000Z",
    createdByActorType: "Workflow",
    createdByActorId: ONBOARDING,
  },
  {
    _id: ID(6),
    name: "by-an-mcp-client",
    createdAt: "2026-09-25T13:25:13.000Z",
    createdByActorType: "McpClient",
    createdByUser: adaUser,
  },
  {
    _id: ID(7),
    name: "by-oneuptime",
    createdAt: "2026-09-24T13:25:13.000Z",
    createdByActorType: "System",
  },
  {
    _id: ID(8),
    name: "from-before-it-was-kept",
    createdAt: "2025-01-24T13:25:13.000Z",
    createdByActorType: null,
  },
];

const NAMED: Map<string, JSONObject> = new Map<string, JSONObject>([
  [TERRAFORM_KEY, { _id: TERRAFORM_KEY, name: "Terraform" }],
  [ONBOARDING, { _id: ONBOARDING, name: "Onboarding" }],
]);

type Read = {
  modelType: { new (): BaseModel };
  query: Record<string, unknown>;
  select: JSONObject;
  sort: JSONObject;
  skip: number;
  limit: number;
  requestOptions?: unknown;
};

let reads: Array<Read> = [];
let rows: Array<JSONObject> = ROWS;
// Holds the next read of the list back, until it is let go.
let heldReads: Array<() => void> = [];
let isHoldingReads: boolean = false;

// The fields the select names, and no other.
const project: (row: JSONObject, select: JSONObject) => JSONObject = (
  row: JSONObject,
  select: JSONObject,
): JSONObject => {
  const projected: JSONObject = {};

  for (const [key, asked] of Object.entries(select)) {
    const value: JSONValue | undefined = row[key];

    if (value === undefined) {
      continue;
    }

    projected[key] =
      asked && typeof asked === "object" && value && typeof value === "object"
        ? project(value as JSONObject, asked as JSONObject)
        : value;
  }

  return projected;
};

const answer: (read: Read) => Array<BaseModel> = (
  read: Read,
): Array<BaseModel> => {
  const ids: Array<string> | null =
    read.query["_id"] instanceof Includes
      ? (read.query["_id"] as Includes).values.map((id: unknown): string => {
          return String(id);
        })
      : null;
  const all: Array<JSONObject> =
    read.modelType === Monitor ? rows : [...NAMED.values()];
  const found: Array<JSONObject> = ids
    ? all.filter((row: JSONObject): boolean => {
        return ids.includes(row["_id"] as string);
      })
    : all.slice(read.skip, read.skip + read.limit);

  return found.map((row: JSONObject): BaseModel => {
    return BaseModel.fromJSONObject(
      project(row, read.select),
      read.modelType,
    ) as BaseModel;
  });
};

const listReads: () => Array<Read> = (): Array<Read> => {
  return reads.filter((read: Read): boolean => {
    return (
      read.modelType === Monitor && !(read.query["_id"] instanceof Includes)
    );
  });
};

const DEFAULT_COLUMNS: Array<unknown> = [
  { field: { name: true }, title: "Name", type: FieldType.Text },
  { field: { description: true }, title: "Description", type: FieldType.Text },
];

type TableOptions = {
  columns?: Array<unknown> | undefined;
  props?: Record<string, unknown> | undefined;
};

const renderTable: (options?: TableOptions) => ReturnType<typeof render> = (
  options: TableOptions = {},
): ReturnType<typeof render> => {
  const props: BaseModelTableProps<Monitor> = {
    modelType: Monitor,
    id: "record-creator-table",
    name: "Monitors",
    userPreferencesKey: PREFS_KEY,
    cardProps: { title: "Monitors" },
    columns: options.columns || DEFAULT_COLUMNS,
    filters: [],
    isDeleteable: false,
    isCreateable: false,
    isViewable: false,
    isEditable: false,
    disableUrlState: true,
    sortBy: "createdAt",
    sortOrder: SortOrder.Descending,
    bulkActions: {
      buttons: [
        {
          title: "Archive",
          icon: IconProp.Archive,
          buttonStyleType: ButtonStyleType.NORMAL,
          onClick: async (): Promise<void> => {
            return undefined;
          },
        },
      ],
    },
    callbacks: {
      deleteItem: async () => {
        return undefined;
      },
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

        if (isHoldingReads) {
          await new Promise<void>((resolve: () => void) => {
            heldReads.push(resolve);
          });
        }

        return {
          data: answer(read),
          count: rows.length,
          skip: read.skip,
          limit: read.limit,
        };
      },
      toJSONArray: () => {
        return [];
      },
      updateById: async () => {
        return undefined;
      },
      showCreateEditModal: (): ReactElement => {
        return <></>;
      },
    },
    ...(options.props || {}),
  } as unknown as BaseModelTableProps<Monitor>;

  return render(<BaseModelTable<Monitor> {...props} />);
};

const click: (element: HTMLElement) => Promise<void> = async (
  element: HTMLElement,
): Promise<void> => {
  await act(async () => {
    fireEvent.click(element);
  });
};

const waitForRows: () => Promise<void> = async (): Promise<void> => {
  await waitFor(() => {
    expect(screen.queryByText(rows[0]!["name"] as string)).not.toBeNull();
  });
};

// The titles of the columns: the first header is the box that selects every row.
const getHeaders: () => Array<string> = (): Array<string> => {
  return screen
    .getAllByRole("columnheader")
    .filter((header: HTMLElement): boolean => {
      return header.querySelector('input[type="checkbox"]') === null;
    })
    .map((header: HTMLElement): string => {
      return (header.textContent || "").trim();
    });
};

const openPicker: () => Promise<HTMLElement> =
  async (): Promise<HTMLElement> => {
    await click(screen.getByRole("button", { name: "More options" }));
    await click(screen.getByText("Columns"));

    return screen.findByTestId("column-customization-modal");
  };

const savePicker: () => Promise<void> = async (): Promise<void> => {
  await click(screen.getByTestId("modal-footer-submit-button"));
  await waitFor(() => {
    expect(screen.queryByTestId("column-customization-modal")).toBeNull();
  });
};

// What a person does: opens the picker, ticks the columns, saves.
const switchColumns: (ids: Array<string>) => Promise<void> = async (
  ids: Array<string>,
): Promise<void> => {
  await openPicker();

  for (const id of ids) {
    await click(screen.getByTestId(`column-toggle-${id}`));
  }

  await savePicker();
};

const showColumns: (shown: {
  hidden: Array<string>;
  order?: Array<string> | undefined;
}) => void = (shown: {
  hidden: Array<string>;
  order?: Array<string> | undefined;
}): void => {
  UserPreferences.saveUserPreferenceByTypeAsJSON({
    key: PREFS_KEY,
    userPreferenceType: UserPreferenceType.BaseModelTableColumns,
    value: {
      order: shown.order || [
        "name",
        "description",
        "createdByUser",
        "createdAt",
      ],
      hidden: shown.hidden,
    },
  });
};

const getRow: (name: string) => HTMLElement = (name: string): HTMLElement => {
  return screen.getByText(name).closest("tr") as HTMLElement;
};

const getCreator: (name: string) => string = (name: string): string => {
  const row: HTMLElement = getRow(name);
  const creator: HTMLElement | null = within(row).queryByTestId(
    "record-creator-name",
  );

  return (creator?.textContent || "").trim();
};

const CREATOR_FIELDS: Array<string> = [
  "createdByUser",
  "createdByActorType",
  "createdByActorId",
];

beforeEach(() => {
  reads = [];
  rows = ROWS;
  heldReads = [];
  isHoldingReads = false;
  mockIsMasterAdmin = true;
  mockCanReadColumn = (): boolean => {
    return true;
  };
  window.localStorage.clear();
  window.history.replaceState({}, "", "/");
  jest
    .spyOn(PermissionGate, "canReadColumn")
    .mockImplementation((_model: unknown, column: string): boolean => {
      return mockCanReadColumn(column);
    });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a list that shows neither column", () => {
  test("offers both in its picker, off, after its own", async () => {
    renderTable();
    await waitForRows();

    expect(getHeaders()).toEqual(["Name", "Description"]);

    const picker: HTMLElement = await openPicker();
    const toggles: Array<string> = Array.from(
      picker.querySelectorAll<HTMLElement>('[data-testid^="column-toggle-"]'),
    ).map((toggle: HTMLElement): string => {
      return toggle.getAttribute("data-testid")!.replace("column-toggle-", "");
    });

    expect(toggles).toEqual([
      "name",
      "description",
      "createdByUser",
      "createdAt",
    ]);
    expect(
      screen.getByTestId("column-customization-count").textContent,
    ).toContain("2 of 4 columns shown");
    expect(within(picker).getByText("Created By")).toBeInTheDocument();
    expect(within(picker).getByText("Created")).toBeInTheDocument();
  });

  test("asks the server for nothing more than its own columns", async () => {
    renderTable();
    await waitForRows();

    expect(Object.keys(listReads()[0]!.select).sort()).toEqual([
      "_id",
      "description",
      "name",
    ]);
  });
});

describe("a list that shows them", () => {
  test("switched on: the rows are read again, once, and each says who created it", async () => {
    renderTable();
    await waitForRows();

    await switchColumns(["createdByUser", "createdAt"]);

    await waitFor(() => {
      expect(getHeaders()).toEqual([
        "Name",
        "Description",
        "Created By",
        "Created",
      ]);
    });

    expect(listReads()).toHaveLength(2);
    expect(listReads()[1]!.select).toEqual({
      _id: true,
      name: true,
      description: true,
      createdByUser: {
        _id: true,
        name: true,
        email: true,
        profilePictureId: true,
      },
      createdByActorType: true,
      createdByActorId: true,
      createdAt: true,
    });

    expect(getCreator("by-a-person")).toBe("Ada Lovelace");
    expect(getCreator("by-someone-without-a-name")).toBe("grace@example.com");
    expect(getCreator("by-someone-deleted-since")).toBe("Deleted user");
    expect(getCreator("by-an-mcp-client")).toBe("Ada Lovelace");
    expect(getCreator("by-oneuptime")).toBe("OneUptime");
  });

  test("a record from before it was kept says so, and names nobody", async () => {
    showColumns({ hidden: ["createdAt"] });
    renderTable();
    await waitForRows();

    const row: HTMLElement = getRow("from-before-it-was-kept");
    const empty: HTMLElement = within(row)
      .getAllByTestId("table-empty-value")
      .find((element: HTMLElement): boolean => {
        return Boolean(element.textContent?.includes("Not recorded"));
      })!;

    expect(getCreator("from-before-it-was-kept")).toBe("");
    expect(empty).toHaveAttribute("title", "Not recorded");
  });

  test("on from the first paint: one read, with them in it", async () => {
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    expect(listReads()).toHaveLength(1);
    expect(Object.keys(listReads()[0]!.select)).toEqual(
      expect.arrayContaining([...CREATOR_FIELDS, "createdAt"]),
    );
    expect(getCreator("by-a-person")).toBe("Ada Lovelace");
  });

  test("a column switched on joins the table with its values: until they land no cell says that nobody recorded them", async () => {
    renderTable();
    await waitForRows();
    isHoldingReads = true;

    await switchColumns(["createdByUser"]);

    await waitFor(() => {
      expect(heldReads).toHaveLength(1);
    });
    expect(getHeaders()).toEqual(["Name", "Description"]);
    expect(screen.queryByText("Not recorded")).toBeNull();

    isHoldingReads = false;
    await act(async () => {
      heldReads[0]!();
    });

    await waitFor(() => {
      expect(getHeaders()).toEqual(["Name", "Description", "Created By"]);
    });
    expect(getCreator("by-a-person")).toBe("Ada Lovelace");
  });

  test("switched off again: nothing is read, and the next read asks for its own columns alone", async () => {
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    await switchColumns(["createdByUser", "createdAt"]);
    await waitFor(() => {
      expect(getHeaders()).toEqual(["Name", "Description"]);
    });
    expect(listReads()).toHaveLength(1);

    await click(screen.getByRole("button", { name: "Name" }));
    await waitFor(() => {
      expect(listReads()).toHaveLength(2);
    });
    expect(Object.keys(listReads()[1]!.select).sort()).toEqual([
      "_id",
      "description",
      "name",
    ]);
  });
});

/*
 * Two more columns in a list that filled its card. On a 1280px laptop, beside
 * the side menu, the Monitors list ran 140px past its card with "Created By"
 * alone, and that was the column out of sight. jsdom lays nothing out: each
 * header cell takes 200px here, the box that selects every row too, and the
 * card is as wide as a test says. packages/E2E/ModelTables measures the real
 * thing.
 */
describe("in a card without the room for them", () => {
  const COLUMN_WIDTH: number = 200;
  const LAPTOP_WIDTH: number = 1280;
  const PHONE_WIDTH: number = 390;

  let cardWidth: number = 0;

  const setWindowWidth: (width: number) => void = (width: number): void => {
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: width,
    });
  };

  const asWideAs: (width: number) => DOMRect = (width: number): DOMRect => {
    return { width: width, right: width, height: 40, bottom: 40 } as DOMRect;
  };

  beforeEach(() => {
    setWindowWidth(LAPTOP_WIDTH);
    // In the rows' own year, where a date has its time and no year.
    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date("2026-10-01T12:00:00.000Z"));
    jest
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: Element): DOMRect {
        if (this.getAttribute("data-testid") === "table-scroll") {
          return asWideAs(cardWidth);
        }

        return asWideAs(
          this.tagName === "TABLE"
            ? this.querySelectorAll("thead th").length * COLUMN_WIDTH
            : 0,
        );
      });
  });

  afterEach(() => {
    forgetRememberedTableFits();
    setWindowWidth(1024);
  });

  // The lines under a cell's own value; one that is empty the table hides.
  const getFolded: (cell: Element) => Array<string> = (
    cell: Element,
  ): Array<string> => {
    return within(cell as HTMLElement)
      .queryAllByTestId(TABLE_FOLDED_VALUE_TEST_ID)
      .map((line: HTMLElement): string => {
        return line.textContent || "";
      })
      .filter((text: string): boolean => {
        return text !== "";
      });
  };

  // A row's cells, after the box that selects it.
  const getCells: (name: string) => Array<Element> = (
    name: string,
  ): Array<Element> => {
    return Array.from(getRow(name).querySelectorAll("td")).slice(1);
  };

  test("with room for both, each is a column of its own", async () => {
    cardWidth = 1000;
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    expect(getHeaders()).toEqual([
      "Name",
      "Description",
      "Created By",
      "Created",
    ]);
    expect(screen.queryAllByTestId(TABLE_FOLDED_VALUE_TEST_ID)).toEqual([]);
  });

  test("with room for one more, the day goes under who created it, as any date in the list", async () => {
    cardWidth = 900;
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    expect(getHeaders()).toEqual(["Name", "Description", "Created By"]);

    const [name, , creator] = getCells("by-a-person");

    expect(getFolded(name!)).toEqual([]);
    // What it is is heard there, and not shown.
    expect(getFolded(creator!)).toEqual([
      expect.stringMatching(/^CreatedSep 30.*\d:\d\d/),
    ]);
    expect(within(creator as HTMLElement).getByText("Created")).toHaveClass(
      "sr-only",
    );
    // On one line, though nobody recorded who: the dash above is narrower.
    expect(getFolded(getCells("from-before-it-was-kept")[2]!)).toEqual([
      expect.stringMatching(/^CreatedJan 24, 2025$/),
    ]);
    expect(screen.getByText("Jan 24, 2025").parentElement).toHaveClass(
      "whitespace-nowrap",
    );
    // Who it was is what it is in any column: a picture beside a name.
    expect(getCreator("by-a-person")).toBe("Ada Lovelace");
    expect(
      within(creator as HTMLElement)
        .getByTestId("record-creator")
        .querySelector("[aria-hidden]"),
    ).not.toBeNull();
  });

  test("with room for neither, both go under the record's name, as one small line", async () => {
    cardWidth = 780;
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    expect(getHeaders()).toEqual(["Name", "Description"]);

    const getLines: (row: string) => Array<string> = (
      row: string,
    ): Array<string> => {
      return getFolded(getCells(row)[0]!);
    };

    // Its own words, all of them: neither column's title before it.
    expect(getLines("by-a-person")).toEqual([
      expect.stringMatching(/^Created Sep 30(, 2026)? by Ada Lovelace$/),
    ]);
    expect(getLines("by-oneuptime")).toEqual([
      expect.stringMatching(/^Created Sep 24(, 2026)? by OneUptime$/),
    ]);
    expect(getLines("by-someone-deleted-since")).toEqual([
      expect.stringMatching(/^Created Sep 28(, 2026)? by Deleted user$/),
    ]);
    // Nobody recorded who: the day is there alone.
    expect(getLines("from-before-it-was-kept")).toEqual([
      "Created Jan 24, 2025",
    ]);
    // A line of text there, with no picture.
    expect(
      within(getCells("by-a-person")[0] as HTMLElement)
        .getByTestId("record-creator")
        .querySelector("[aria-hidden]"),
    ).toBeNull();
  });

  test.each([
    ["createdAt", /^Created by Ada Lovelace$/],
    ["createdByUser", /^Created Sep 30(, 2026)?$/],
  ])(
    "one of them alone goes there too (%s off)",
    async (hidden: string, text: RegExp) => {
      cardWidth = 780;
      showColumns({ hidden: [hidden] });
      renderTable();
      await waitForRows();

      expect(getHeaders()).toEqual(["Name", "Description"]);
      expect(getFolded(getCells("by-a-person")[0]!)).toEqual([
        expect.stringMatching(text),
      ]);
    },
  );

  test("a list that folds columns of its own keeps them: these two fold before they do, under the name though a number comes first", async () => {
    cardWidth = 900;
    showColumns({
      hidden: [],
      order: [
        "monitorType",
        "name",
        "description",
        "createdByUser",
        "createdAt",
      ],
    });
    renderTable({
      columns: [
        { field: { monitorType: true }, title: "Type", type: FieldType.Text },
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { description: true },
          title: "Description",
          type: FieldType.Text,
          hideBelowLargeScreen: true,
          foldInto: "name",
        },
      ],
    });
    await waitForRows();

    expect(getHeaders()).toEqual(["Type", "Name", "Description"]);

    const [type, name] = getCells("by-a-person");

    expect(getFolded(type!)).toEqual([]);
    expect(getFolded(name!)).toEqual([
      expect.stringMatching(/^Created Sep 30(, 2026)? by Ada Lovelace$/),
    ]);
  });

  test("a list with a day of its own keeps it, and the line says who alone", async () => {
    cardWidth = 780;
    showColumns({ hidden: [] });
    renderTable({
      columns: [
        { field: { name: true }, title: "Name", type: FieldType.Text },
        { field: { createdAt: true }, title: "Added", type: FieldType.Date },
        {
          field: { description: true },
          title: "Description",
          type: FieldType.Text,
        },
      ],
    });
    await waitForRows();

    expect(getHeaders()).toEqual(["Name", "Description", "Added"]);
    expect(getFolded(getCells("by-a-person")[0]!)).toEqual([
      "Created by Ada Lovelace",
    ]);
  });

  test("the day alone says what it is under the name, though the list says who in a column of its own", async () => {
    cardWidth = 900;
    showColumns({ hidden: [] });
    renderTable({
      columns: [
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { description: true },
          title: "Description",
          type: FieldType.Text,
          hideBelowLargeScreen: true,
          foldInto: "name",
        },
        {
          field: { createdByUser: { name: true } },
          title: "Added By",
          type: FieldType.Element,
          getElement: (): ReactElement => {
            return <span>Added by someone</span>;
          },
        },
      ],
    });
    await waitForRows();

    expect(getHeaders()).toEqual(["Name", "Description", "Added By"]);
    expect(getFolded(getCells("by-a-person")[0]!)).toEqual([
      expect.stringMatching(/^Created Sep 30(, 2026)?$/),
    ]);
  });

  test("a phone's card has room down the page: both are fields of it, the picture too", async () => {
    setWindowWidth(PHONE_WIDTH);
    cardWidth = 342;
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    expect(screen.queryAllByTestId(TABLE_FOLDED_VALUE_TEST_ID)).toEqual([]);
    expect(screen.getAllByText("Created")).toHaveLength(ROWS.length);
    // Not on the card of the record nobody recorded it for.
    expect(screen.getAllByText("Created By")).toHaveLength(ROWS.length - 1);
    expect(
      screen
        .getAllByTestId("record-creator")[0]!
        .querySelector("[aria-hidden]"),
    ).not.toBeNull();
  });
});

describe("an API key and a workflow are named", () => {
  test("by their names, read once for the page", async () => {
    showColumns({ hidden: ["createdAt"] });
    renderTable();
    await waitForRows();

    await waitFor(() => {
      expect(getCreator("by-an-api-key")).toBe("Terraform (API key)");
    });
    await waitFor(() => {
      expect(getCreator("by-a-workflow")).toBe("Onboarding (workflow)");
    });

    expect(
      reads.filter((read: Read): boolean => {
        return read.modelType === ApiKey;
      }),
    ).toHaveLength(1);
    expect(
      reads.filter((read: Read): boolean => {
        return read.modelType === Workflow;
      }),
    ).toHaveLength(1);
  });

  test("by what they are, to a reader who may not read the project's keys", async () => {
    jest
      .spyOn(PermissionGate, "canReadColumn")
      .mockImplementation((model: unknown): boolean => {
        return !(model instanceof ApiKey) && !(model instanceof Workflow);
      });
    showColumns({ hidden: ["createdAt"] });
    renderTable();
    await waitForRows();

    expect(getCreator("by-an-api-key")).toBe("API key");
    expect(getCreator("by-a-workflow")).toBe("Workflow");
    expect(
      reads.some((read: Read): boolean => {
        return read.modelType !== Monitor;
      }),
    ).toBe(false);
  });
});

describe("sorting", () => {
  test("by Created By: the people by name, then what is no person a kind at a time, both ways", async () => {
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    await click(screen.getByRole("button", { name: "Created By" }));
    await waitFor(() => {
      expect(listReads()).toHaveLength(2);
    });
    await click(screen.getByRole("button", { name: "Created By" }));
    await waitFor(() => {
      expect(listReads()).toHaveLength(3);
    });

    const sorts: Array<JSONObject> = [
      listReads()[1]!.sort,
      listReads()[2]!.sort,
    ];

    expect(sorts).toEqual(
      expect.arrayContaining([
        {
          createdByUser: { name: "ASC" },
          createdByActorType: "ASC",
        },
        {
          createdByUser: { name: { direction: "DESC", nulls: "LAST" } },
          createdByActorType: "ASC",
        },
      ]),
    );

    for (const sort of sorts) {
      expect(Object.keys(sort)).toEqual([
        "createdByUser",
        "createdByActorType",
      ]);
    }
  });

  test("by Created, as by any date", async () => {
    showColumns({ hidden: [] });
    renderTable({ props: { sortBy: undefined, sortOrder: undefined } });
    await waitForRows();

    await click(screen.getByRole("button", { name: "Created" }));
    await waitFor(() => {
      expect(listReads()).toHaveLength(2);
    });
    expect(Object.keys(listReads()[1]!.sort)).toEqual(["createdAt"]);
  });

  test("a layout saved on page 2 of a list that is newest first stays on page 2", async () => {
    rows = Array.from({ length: 25 }, (_value: unknown, index: number) => {
      return { _id: ID(100 + index), name: `monitor-${index}` };
    });
    renderTable();
    await waitForRows();

    await click(screen.getByRole("button", { name: "Go to page 2" }));
    await waitFor(() => {
      expect(screen.queryByText("monitor-10")).not.toBeNull();
    });

    await switchColumns(["description"]);
    await waitFor(() => {
      expect(getHeaders()).toEqual(["Name"]);
    });

    expect(screen.queryByText("monitor-10")).not.toBeNull();
    expect(listReads()[listReads().length - 1]!.skip).toBe(10);
  });
});

describe("a list that offers neither, or one of them", () => {
  const getToggles: () => Promise<Array<string>> = async (): Promise<
    Array<string>
  > => {
    const picker: HTMLElement = await openPicker();

    return Array.from(
      picker.querySelectorAll<HTMLElement>('[data-testid^="column-toggle-"]'),
    ).map((toggle: HTMLElement): string => {
      return toggle.getAttribute("data-testid")!.replace("column-toggle-", "");
    });
  };

  test("a list with columns of its own for them keeps those alone", async () => {
    renderTable({
      columns: [
        ...DEFAULT_COLUMNS,
        {
          field: { createdByUser: { name: true } },
          title: "Added By",
          type: FieldType.Entity,
        },
        {
          field: { createdAt: true },
          title: "Added",
          type: FieldType.DateTime,
        },
      ],
    });
    await waitForRows();

    expect(await getToggles()).toEqual([
      "name",
      "description",
      "createdByUser",
      "createdAt",
    ]);
    expect(screen.queryByText("Created By")).toBeNull();
  });

  test("a list that says who created each in a cell of its own is offered Created alone", async () => {
    renderTable({
      props: { selectMoreFields: { createdByUser: { name: true } } },
    });
    await waitForRows();

    expect(await getToggles()).toEqual(["name", "description", "createdAt"]);
  });

  test("a reader who may not read who created a record is not offered it, and no read asks for it - not even for a layout everyone was given", async () => {
    mockIsMasterAdmin = false;
    mockCanReadColumn = (column: string): boolean => {
      return !column.startsWith("createdBy");
    };
    showColumns({ hidden: [] });
    renderTable();
    await waitForRows();

    expect(getHeaders()).toEqual(["Name", "Description", "Created"]);

    for (const field of CREATOR_FIELDS) {
      expect(Object.keys(listReads()[0]!.select)).not.toContain(field);
    }

    expect(await getToggles()).toEqual(["name", "description", "createdAt"]);
  });

  test("a list of what nobody can create is offered when it was first seen, and no creator", async () => {
    mockIsMasterAdmin = false;
    rows = [];
    renderTable({
      columns: [
        { field: { name: true }, title: "Name", type: FieldType.Text },
        { field: { kind: true }, title: "Kind", type: FieldType.Text },
      ],
      props: { modelType: KubernetesResource },
    });

    await waitFor(() => {
      expect(reads.length).toBeGreaterThan(0);
    });

    expect(await getToggles()).toEqual(["name", "kind", "createdAt"]);
  });

  test("a list whose rows are not records has neither (disableRecordCreator)", async () => {
    renderTable({ props: { disableRecordCreator: true } });
    await waitForRows();

    expect(await getToggles()).toEqual(["name", "description"]);
  });

  test("a list of one column has no picker, as before", async () => {
    renderTable({ columns: [DEFAULT_COLUMNS[0]] });
    await waitForRows();

    expect(screen.queryByRole("button", { name: "More options" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Columns" })).toBeNull();
  });
});

describe("Export CSV", () => {
  let downloads: Array<string> = [];

  beforeEach(() => {
    downloads = [];
    jest
      .spyOn(TableColumnsToCsv, "downloadCsv")
      .mockImplementation((file: { csv: string }): void => {
        downloads.push(file.csv);
      });
  });

  const selectPage: (container: HTMLElement) => Promise<void> = async (
    container: HTMLElement,
  ): Promise<void> => {
    await click(
      container.querySelectorAll<HTMLInputElement>(
        'input[type="checkbox"]',
      )[0]!,
    );
  };

  const exportCsv: () => Promise<Array<string>> = async (): Promise<
    Array<string>
  > => {
    await click(screen.getByText("Bulk Actions"));
    await click(await screen.findByText("Export CSV"));

    await waitFor(() => {
      expect(downloads).toHaveLength(1);
    });

    return downloads[0]!.split("\r\n");
  };

  test("writes who created each record, in the words of its cell, and nothing for one nobody recorded", async () => {
    showColumns({ hidden: ["createdAt", "description"] });
    const { container } = renderTable();
    await waitForRows();
    await waitFor(() => {
      expect(getCreator("by-an-api-key")).toBe("Terraform (API key)");
    });

    await selectPage(container);

    expect(await exportCsv()).toEqual([
      "Name,Created By",
      "by-a-person,Ada Lovelace",
      "by-someone-without-a-name,grace@example.com",
      "by-someone-deleted-since,Deleted user",
      "by-an-api-key,Terraform (API key)",
      "by-a-workflow,Onboarding (workflow)",
      "by-an-mcp-client,Ada Lovelace via an MCP client",
      "by-oneuptime,OneUptime",
      "from-before-it-was-kept,",
    ]);
  });

  test("rows selected before the column was switched on are read again, on every page", async () => {
    rows = Array.from({ length: 12 }, (_value: unknown, index: number) => {
      return {
        _id: ID(200 + index),
        name: `monitor-${index}`,
        createdByActorType: "User",
        createdByUser: adaUser,
      };
    });

    const { container } = renderTable({
      props: { fetchRequestOptions: { isMultiTenantRequest: true } },
    });
    await waitForRows();
    await selectPage(container);
    await click(screen.getByRole("button", { name: "Go to page 2" }));
    await waitFor(() => {
      expect(screen.queryByText("monitor-10")).not.toBeNull();
    });

    await switchColumns(["description", "createdByUser"]);
    await waitFor(() => {
      expect(getHeaders()).toEqual(["Name", "Created By"]);
    });

    const readsById: Array<Read> = reads.filter((read: Read): boolean => {
      return read.query["_id"] instanceof Includes;
    });

    expect(readsById).toHaveLength(1);
    expect((readsById[0]!.query["_id"] as Includes).values).toHaveLength(10);
    // Read as the list reads its own rows.
    expect(readsById[0]!.requestOptions).toEqual({
      isMultiTenantRequest: true,
    });

    const lines: Array<string> = await exportCsv();

    expect(lines).toHaveLength(11);
    expect(lines[1]).toBe("monitor-0,Ada Lovelace");
    expect(lines[10]).toBe("monitor-9,Ada Lovelace");
  });

  test("a selected row deleted since keeps what it held, and holds nothing back", async () => {
    const { container } = renderTable();
    await waitForRows();
    await selectPage(container);
    rows = ROWS.slice(1);

    await switchColumns(["description", "createdByUser"]);
    await waitFor(() => {
      expect(getHeaders()).toEqual(["Name", "Created By"]);
    });

    const lines: Array<string> = await exportCsv();

    expect(lines[1]).toBe("by-a-person,");
    expect(lines[2]).toBe("by-someone-without-a-name,grace@example.com");
  });
});
