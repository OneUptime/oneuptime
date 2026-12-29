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
 * Going to a page of a real BaseModelTable by its number (#22017): what the
 * table asks the server for, what it does with a number past the end, and
 * which answer it draws when a slow page and something newer are out at once.
 *
 * The server below answers as the API does (BaseAPI.getList): it counts up
 * to countUpTo, or to the end of the page where that is further, and says so
 * when more match.
 */

// A real BaseModelTable is a lot of tree; see BaseModelTableAttributeColumns.
configure({ asyncUtilTimeout: 15000 });

type OnEvent = (modelId: unknown) => void;

// Who listens for incidents that were created, changed or deleted.
const listeners: Map<string, OnEvent> = new Map<string, OnEvent>();

jest.mock("../../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      isStarted: (): boolean => {
        return true;
      },
      listenToModelEvent: (
        listen: { eventType: string },
        onEvent: OnEvent,
      ): (() => void) => {
        listeners.set(listen.eventType, onEvent);
        return (): void => {
          listeners.delete(listen.eventType);
        };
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
} from "../../../../UI/Components/ModelTable/BaseModelTable";
import FieldType from "../../../../UI/Components/Types/FieldType";
import ProjectUtil from "../../../../UI/Utils/Project";
import TableFilterUrlState from "../../../../UI/Utils/TableFilterUrlState";
import UniqueNamesApi from "../../../../UI/Utils/UniqueNamesApi";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Log from "../../../../Models/AnalyticsModels/Log";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import Search from "../../../../Types/BaseDatabase/Search";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";
import { JSONObject } from "../../../../Types/JSON";

const PROJECT_ID: string = "8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";
const TABLE_KEY: string = "incidents-table";

interface Read {
  query: Record<string, unknown>;
  skip: number;
  limit: number;
  sort: Record<string, unknown>;
  countUpTo?: number | undefined;
}

interface HeldRead {
  read: Read;
  answer: () => void;
}

// What the server holds, and what it was asked.
let total: number = 0;
const TOTAL_FOUND_BY_SEARCH: number = 12;
let reads: Array<Read> = [];
let heldReads: Array<HeldRead> = [];
let isHeld: (read: Read) => boolean;
let isRefused: (read: Read) => boolean;
// The rows of every page the table drew.
let drawn: Array<Array<string>> = [];

function isSearch(read: Read): boolean {
  return read.query["_multiFieldSearch"] !== undefined;
}

function titleOf(index: number, read: Read): string {
  return `${isSearch(read) ? "Checkout" : "Incident"} ${String(index + 1)}`;
}

function answerTo(read: Read): ListResult<Incident> {
  const matching: number = isSearch(read) ? TOTAL_FOUND_BY_SEARCH : total;
  const countedTo: number =
    read.countUpTo === undefined
      ? Infinity
      : Math.max(read.countUpTo, read.skip + read.limit);
  const rows: Array<JSONObject> = [];

  for (
    let index: number = read.skip;
    index < Math.min(read.skip + read.limit, matching);
    index++
  ) {
    rows.push({ _id: `id-${index + 1}`, title: titleOf(index, read) });
  }

  return {
    data: rows as unknown as Array<Incident>,
    count: Math.min(matching, countedTo),
    skip: read.skip,
    limit: read.limit,
    ...(matching > countedTo ? { isCountCapped: true } : {}),
  };
}

const callbacks: BaseTableCallbacks<Incident> = {
  deleteItem: async () => {
    total -= 1;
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
  getList: async (read: Read): Promise<ListResult<Incident>> => {
    reads.push(read);

    if (isHeld(read)) {
      await new Promise<void>((resolve: () => void) => {
        heldReads.push({ read: read, answer: resolve });
      });
    }

    if (isRefused(read)) {
      throw new Error("The server took too long to answer.");
    }

    return answerTo(read);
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

async function renderTable(
  overrides: Partial<BaseModelTableProps<Incident>> = {},
): Promise<void> {
  const props: BaseModelTableProps<Incident> = {
    modelType: Incident,
    id: TABLE_KEY,
    name: "Incidents",
    singularName: "Incident",
    pluralName: "Incidents",
    urlStateKey: TABLE_KEY,
    initialItemsOnPage: 10,
    sortBy: "createdAt",
    sortOrder: SortOrder.Descending,
    columns: [{ field: { title: true }, title: "Title", type: FieldType.Text }],
    filters: [{ field: { title: true }, title: "Title", type: FieldType.Text }],
    searchableFields: ["title"],
    cardProps: { title: "Incidents", description: "Every incident" },
    isDeleteable: false,
    isCreateable: false,
    isViewable: false,
    isEditable: false,
    callbacks: callbacks,
    onFetchSuccess: (items: Array<Incident>): void => {
      drawn.push(
        items.map((item: Incident): string => {
          return String(item.title);
        }),
      );
    },
    ...overrides,
  } as unknown as BaseModelTableProps<Incident>;

  render(<BaseModelTable<Incident> {...props} />);
  await settled();
}

async function pause(milliseconds: number): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, milliseconds);
    });
  });
}

/*
 * Every read that is not held has answered, and the table has drawn it: a
 * read, the read of another page it leads to, and the drawing of that.
 */
async function settled(): Promise<void> {
  for (let round: number = 0; round < 3; round++) {
    await pause(0);
  }
}

function skips(): Array<number> {
  return reads.map((read: Read): number => {
    return read.skip;
  });
}

function summary(): string {
  return screen.getByTestId("pagination-summary").textContent || "";
}

function pages(): Array<string> {
  return screen
    .getAllByTestId(/^pagination-(page|ellipsis)-/)
    .map((slot: HTMLElement): string => {
      return slot.textContent || "";
    });
}

function currentPage(): HTMLElement {
  return document.querySelector<HTMLElement>('nav [aria-current="page"]')!;
}

function pageInAddress(): unknown {
  return TableFilterUrlState.read(TABLE_KEY, "view")?.["page"];
}

async function goToPage(pageNumber: number): Promise<void> {
  fireEvent.click(currentPage());
  const input: HTMLElement = screen.getByTestId("pagination-go-to-page-input");
  fireEvent.change(input, { target: { value: String(pageNumber) } });
  fireEvent.keyDown(input, { key: "Enter" });
  await settled();
}

async function search(text: string): Promise<void> {
  const input: HTMLInputElement = document.querySelector<HTMLInputElement>(
    'input[type="text"][data-unsaved-changes-ignore]',
  )!;

  fireEvent.change(input, { target: { value: text } });
  // The search waits 300 ms for the reader to stop typing.
  await pause(350);
  await settled();
}

async function answerHeldRead(skip: number): Promise<void> {
  const held: HeldRead = heldReads.find((candidate: HeldRead): boolean => {
    return candidate.read.skip === skip;
  })!;

  held.answer();
  await settled();
}

beforeEach(() => {
  total = 0;
  reads = [];
  heldReads = [];
  drawn = [];
  listeners.clear();
  isHeld = (): boolean => {
    return false;
  };
  isRefused = (): boolean => {
    return false;
  };
  window.history.replaceState(window.history.state, "", "/dashboard/incidents");
  TableFilterUrlState.resetClaimedKeys();
  window.localStorage.clear();
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  // Which records share a name: none here (#11021).
  jest.spyOn(UniqueNamesApi, "readSharedNames").mockResolvedValue({
    groups: [],
    createdAt: {},
  });
});

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
  jest.restoreAllMocks();
});

describe("a list of more records than it counts", () => {
  test("numbers its pages, and page 1 is a click away from a page far in", async () => {
    total = 12345;
    await renderTable();

    expect(summary()).toBe("Showing 1-10 of 10,000+ incidents");
    expect(pages()).toEqual(["1", "2", "3", "…"]);

    await goToPage(57);

    expect(summary()).toBe("Showing 561-570 of 10,000+ incidents");
    expect(pages()).toEqual(["1", "…", "57", "…"]);
    expect(pageInAddress()).toBe(57);

    fireEvent.click(screen.getByTestId("pagination-page-1"));
    await settled();

    expect(drawn.pop()![0]).toBe("Incident 1");
    // One read for each page, and nothing else.
    expect(skips()).toEqual([0, 560, 0]);
  });

  test("a page past its cap is read like any other", async () => {
    total = 12345;
    await renderTable();

    await goToPage(1200);

    expect(drawn.pop()![0]).toBe("Incident 11991");
    expect(summary()).toBe("Showing 11,991-12,000 of 12,000+ incidents");
    expect(pages()).toEqual(["1", "…", "1,200", "…"]);
  });

  test("a number past the end opens the last page, and no empty one on the way", async () => {
    total = 12345;
    await renderTable();

    await goToPage(99999999);

    /*
     * The page asked for has no rows, and its answer says how many there are:
     * one more read, of the last page.
     */
    expect(skips()).toEqual([0, 999999980, 12340]);
    expect(drawn).toHaveLength(2);
    expect(drawn[1]).toEqual([
      "Incident 12341",
      "Incident 12342",
      "Incident 12343",
      "Incident 12344",
      "Incident 12345",
    ]);
    // The last page knows how long the list is.
    expect(summary()).toBe("Showing 12,341-12,345 of 12,345 incidents");
    expect(pages()).toEqual(["1", "…", "1,233", "1,234", "1,235"]);
    expect(screen.getByTestId("pagination-next-button")).toBeDisabled();
    expect(pageInAddress()).toBe(1235);
  });
});

describe("a page number in the address", () => {
  test("past the end shows the last page, and the address follows", async () => {
    total = 23;
    TableFilterUrlState.write(TABLE_KEY, "view", { page: 40 });
    await renderTable();

    expect(skips()).toEqual([390, 20]);
    expect(drawn).toEqual([["Incident 21", "Incident 22", "Incident 23"]]);
    expect(currentPage()).toHaveTextContent("3");
    expect(pageInAddress()).toBe(3);
  });

  test("of a list with nothing in it shows the empty list, on page 1", async () => {
    TableFilterUrlState.write(TABLE_KEY, "view", { page: 40 });
    await renderTable();

    expect(skips()).toEqual([390, 0]);
    expect(drawn).toEqual([[]]);
    expect(pageInAddress()).toBeUndefined();
  });
});

describe("what the list was narrowed and ordered to", () => {
  test("survives a jump: filter, search, order and the address", async () => {
    total = 500;
    TableFilterUrlState.write(TABLE_KEY, "filter", {
      title: new Search("Incident"),
    });
    TableFilterUrlState.write(TABLE_KEY, "view", {
      sortBy: "title",
      sortOrder: SortOrder.Ascending,
    });
    await renderTable();

    await goToPage(12);

    const [first, jumped] = reads as [Read, Read];
    expect(jumped.skip).toBe(110);
    expect(jumped.sort).toEqual({ title: SortOrder.Ascending });
    expect(jumped.query).toEqual(first.query);
    expect((jumped.query["title"] as Search<string>).toString()).toBe(
      "Incident",
    );
    expect(TableFilterUrlState.read(TABLE_KEY, "view")).toEqual({
      sortBy: "title",
      sortOrder: SortOrder.Ascending,
      page: 12,
    });
    expect(TableFilterUrlState.read(TABLE_KEY, "filter")).toEqual({
      title: expect.anything(),
    });
  });

  test("a new search starts at its first page", async () => {
    total = 500;
    await renderTable();
    await goToPage(12);

    await search("Checkout");

    expect(drawn.pop()![0]).toBe("Checkout 1");
    expect(summary()).toBe("Showing 1-10 of 12 incidents");
    expect(pageInAddress()).toBeUndefined();
    // Page 12 of the search is not read on the way there.
    expect(skips()).toEqual([0, 110, 0]);
  });
});

/*
 * A page far into a long list takes the server seconds. Whatever the reader
 * asked for since is what they are waiting for.
 */
describe("a slow page and something newer", () => {
  beforeEach(() => {
    total = 12345;
    isHeld = (read: Read): boolean => {
      return read.skip > 0;
    };
  });

  test("the page that answers last is not put over what a search found", async () => {
    await renderTable();
    await goToPage(1200);
    expect(summary()).toBe("Loading...");

    await search("Checkout");
    expect(summary()).toBe("Showing 1-10 of 12 incidents");

    await answerHeldRead(11990);

    expect(screen.getByText("Checkout 1")).toBeInTheDocument();
    expect(screen.queryByText("Incident 11991")).toBeNull();
    expect(summary()).toBe("Showing 1-10 of 12 incidents");
  });

  test("the page that answers first is not drawn while the newer one is awaited", async () => {
    await renderTable();
    await goToPage(1200);
    // The same page, in the order of its titles: read as slowly.
    fireEvent.click(screen.getByRole("button", { name: /Title/ }));
    await settled();
    expect(heldReads).toHaveLength(2);

    heldReads[0]!.answer();
    await settled();

    expect(screen.queryByText("Incident 11991")).toBeNull();
    // Still waiting, and saying so.
    expect(summary()).toBe("Loading...");

    heldReads[1]!.answer();
    await settled();

    expect(heldReads[1]!.read.sort).toEqual({ title: SortOrder.Ascending });
    expect(screen.getByText("Incident 11991")).toBeInTheDocument();
    expect(summary()).toBe("Showing 11,991-12,000 of 12,000+ incidents");
  });

  test("a page that fails after the search answered says nothing", async () => {
    isRefused = (read: Read): boolean => {
      return read.skip > 0;
    };
    await renderTable();
    await goToPage(1200);
    await search("Checkout");

    await answerHeldRead(11990);

    expect(screen.getByText("Checkout 1")).toBeInTheDocument();
    expect(screen.queryByText(/took too long/)).toBeNull();
  });
});

/*
 * A search shows its load in its own box, and the rows stay as they are. The
 * footer was told of no load at all while a search was on: a page turned
 * within one was named under the rows of the page before.
 */
describe("the loader and a search", () => {
  const TOTAL_PAGES_FOUND: number = 2;

  test("a page turned within a search is loading until its rows are there", async () => {
    await renderTable();
    await search("Checkout");
    isHeld = (read: Read): boolean => {
      return read.skip > 0;
    };

    await goToPage(TOTAL_PAGES_FOUND);

    expect(summary()).toBe("Loading...");
    expect(screen.getByText("Checkout 1")).toBeInTheDocument();

    await answerHeldRead(10);

    expect(summary()).toBe("Showing 11-12 of 12 incidents");
    expect(screen.getByText("Checkout 11")).toBeInTheDocument();
  });

  test("a new search leaves the rows and the footer as they are until it answers", async () => {
    total = 23;
    await renderTable();
    isHeld = isSearch;

    await search("Checkout");

    expect(heldReads).toHaveLength(1);
    expect(screen.getByText("Incident 1")).toBeInTheDocument();
    expect(summary()).toBe("Showing 1-10 of 23 incidents");
  });

  test("a list opened with a search in its address is loading, not empty", async () => {
    TableFilterUrlState.write(TABLE_KEY, "view", { search: "Checkout" });
    isHeld = isSearch;
    await renderTable();

    expect(summary()).toBe("Loading...");

    await answerHeldRead(0);

    expect(summary()).toBe("Showing 1-10 of 12 incidents");
  });
});

describe("a page that could not be read", () => {
  test("says so, and keeps the way back to the pages that can", async () => {
    total = 12345;
    isRefused = (read: Read): boolean => {
      return read.skip > 0;
    };
    await renderTable();

    await goToPage(1200);

    expect(screen.getByText(/took too long/)).toBeInTheDocument();
    expect(summary()).toBe("");
    expect(currentPage()).toHaveTextContent("1,200");

    fireEvent.click(screen.getByTestId("pagination-page-1"));
    await settled();

    expect(screen.queryByText(/took too long/)).toBeNull();
    expect(screen.getByText("Incident 1")).toBeInTheDocument();
  });
});

describe("rows that go while the reader is on the last page", () => {
  test("deleted by someone else: the live read shows the page that is the last now", async () => {
    total = 21;
    TableFilterUrlState.write(TABLE_KEY, "view", { page: 3 });
    await renderTable();
    expect(drawn).toEqual([["Incident 21"]]);

    total = 12;
    act(() => {
      listeners.get("Delete")!("id-21");
    });
    await waitFor(() => {
      expect(currentPage()).toHaveTextContent("2");
    });
    await settled();

    expect(drawn.pop()).toEqual(["Incident 11", "Incident 12"]);
    expect(skips()).toEqual([20, 20, 10]);
    expect(summary()).toBe("Showing 11-12 of 12 incidents");
  });
});

/*
 * Logs, spans and the like never count: the server reads one row more than
 * the page holds and says whether there was one. Past the end it says how
 * many there are (ou-analytics-api's handle_get_list).
 */
describe("a list that never counts", () => {
  test("numbers the pages it knows of, and past the end opens the last", async () => {
    const lines: number = 575;
    const logReads: Array<number> = [];

    await renderTable({
      modelType: Log,
      sortBy: "time",
      columns: [{ field: { body: true }, title: "Line", type: FieldType.Text }],
      filters: [],
      searchableFields: [],
      name: "Logs",
      singularName: "Log",
      pluralName: "Logs",
      onFetchSuccess: undefined,
      callbacks: {
        ...callbacks,
        getList: async (read: Read): Promise<ListResult<Log>> => {
          logReads.push(read.skip);
          const rows: Array<JSONObject> = [];

          for (
            let index: number = read.skip;
            index < Math.min(read.skip + read.limit, lines);
            index++
          ) {
            rows.push({ _id: `log-${index}`, body: `Line ${index + 1}` });
          }

          const hasMore: boolean = read.skip + read.limit < lines;

          return {
            data: rows as unknown as Array<Log>,
            count:
              rows.length > 0
                ? read.skip + rows.length + (hasMore ? 1 : 0)
                : lines,
            hasMore: hasMore,
            skip: read.skip,
            limit: read.limit,
          };
        },
      },
    } as unknown as Partial<BaseModelTableProps<Incident>>);

    expect(summary()).toBe("Showing 1-10+ logs");
    expect(pages()).toEqual(["1", "2", "…"]);

    await goToPage(9000);

    expect(logReads).toEqual([0, 89990, 570]);
    expect(screen.getByText("Line 575")).toBeInTheDocument();
    expect(summary()).toBe("Showing 571-575 logs");
    expect(pages()).toEqual(["1", "…", "56", "57", "58"]);
    expect(screen.getByTestId("pagination-next-button")).toBeDisabled();
  });
});
