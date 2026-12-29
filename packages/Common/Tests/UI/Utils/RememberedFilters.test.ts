import LocalStorage from "../../../UI/Utils/LocalStorage";
import RememberedFilters, {
  RememberedList,
  WHOLE_LIST_QUERY,
} from "../../../UI/Utils/RememberedFilters";
import TableFilterUrlState from "../../../UI/Utils/TableFilterUrlState";
import UserUtil from "../../../UI/Utils/User";
import { VoidFunction } from "../../../Types/FunctionTypes";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * What a list remembers of its filters, and when it says it again (#16266).
 * Each test opens a page by its address, as the browser would, and reads the
 * address the list then takes its filters from.
 */

const MORGAN: string = "00000000-0000-4000-8000-0000000000f1";
const SAM: string = "00000000-0000-4000-8000-0000000000f2";
const INCIDENTS: string = "/dashboard/project-a/incidents/unresolved";

const LIST: RememberedList = { listKey: "incidents-table" };
const CHIPS: { [key: string]: Array<string> } = {
  selectedOwnerKeys: ["team:payments"],
};

let close: VoidFunction | null = null;

// Opens a page with the list on it, and says what its address then is.
const open: (address: string, list?: RememberedList) => URLSearchParams = (
  address: string,
  list: RememberedList = LIST,
): URLSearchParams => {
  leave();
  window.history.replaceState(null, "", address);
  RememberedFilters.restore(list);
  close = RememberedFilters.open(list);

  return new URLSearchParams(window.location.search);
};

const leave: VoidFunction = (): void => {
  close?.();
  close = null;
};

// Picks chips on the open list by hand.
const pick: (chips: { [key: string]: Array<string> } | null) => void = (
  chips: { [key: string]: Array<string> } | null,
): void => {
  TableFilterUrlState.write(LIST.listKey, "facets", chips);
  RememberedFilters.remember(LIST.listKey);
};

const chipsIn: (params: URLSearchParams) => unknown = (
  params: URLSearchParams,
): unknown => {
  return JSON.parse(params.get("incidents-table-facets") || "null");
};

const signIn: (userId: string) => void = (userId: string): void => {
  LocalStorage.setItem("user_id", userId);
};

describe("RememberedFilters", () => {
  beforeEach(() => {
    localStorage.clear();
    signIn(MORGAN);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    leave();
    localStorage.clear();
    window.history.replaceState(null, "", "/");
  });

  test("a list opens with the filters last set on it", () => {
    open(INCIDENTS);
    pick(CHIPS);

    expect(chipsIn(open(INCIDENTS))).toEqual(CHIPS);
    expect(RememberedFilters.isRestored(LIST.listKey)).toBe(true);
  });

  test("clearing the filters forgets them", () => {
    open(INCIDENTS);
    pick(CHIPS);
    pick(null);

    expect(open(INCIDENTS).toString()).toBe("");
    expect(
      Object.keys(localStorage).filter((key: string): boolean => {
        return key !== "user_id";
      }),
    ).toEqual([]);
  });

  test("each project, page and person has its own", () => {
    open(INCIDENTS);
    pick(CHIPS);

    expect(open("/dashboard/project-b/incidents/unresolved").toString()).toBe(
      "",
    );
    expect(open("/dashboard/project-a/incidents").toString()).toBe("");

    signIn(SAM);
    expect(open(INCIDENTS).toString()).toBe("");

    signIn(MORGAN);
    expect(chipsIn(open(INCIDENTS))).toEqual(CHIPS);
  });

  test("a page is the same with a slash at the end of its path", () => {
    open(`${INCIDENTS}/`);
    pick(CHIPS);

    expect(chipsIn(open(INCIDENTS))).toEqual(CHIPS);
  });

  test("an address with filters wins, and what is remembered stays", () => {
    open(INCIDENTS);
    pick(CHIPS);

    const link: string = `${INCIDENTS}?incidents-table-facets=${encodeURIComponent(
      JSON.stringify({ selectedOwnerKeys: ["team:search"] }),
    )}`;

    expect(chipsIn(open(link))).toEqual({ selectedOwnerKeys: ["team:search"] });
    expect(RememberedFilters.isRestored(LIST.listKey)).toBe(false);
    expect(chipsIn(open(INCIDENTS))).toEqual(CHIPS);
  });

  test("an address on the list's second page, or with a search, is left as it is", () => {
    open(INCIDENTS);
    pick(CHIPS);

    const secondPage: string = `incidents-table-view=${encodeURIComponent(
      JSON.stringify({ page: 2 }),
    )}`;

    expect(open(`${INCIDENTS}?${secondPage}`).toString()).toBe(
      new URLSearchParams(secondPage).toString(),
    );
  });

  test("a link to the whole list opens the whole list", () => {
    open(INCIDENTS);
    pick(CHIPS);

    const whole: string = new URLSearchParams(WHOLE_LIST_QUERY).toString();

    expect(open(`${INCIDENTS}?${whole}`).toString()).toBe(whole);
    // And that once: the next visit finds the filters again.
    expect(chipsIn(open(INCIDENTS))).toEqual(CHIPS);
  });

  test("a change made by hand on a link is remembered as the list then shows it", () => {
    open(INCIDENTS);
    pick(CHIPS);

    const dialog: string = JSON.stringify({ title: "checkout" });
    open(`${INCIDENTS}?incidents-table-filter=${encodeURIComponent(dialog)}`);
    pick({ selectedOwnerKeys: ["team:search"] });

    const next: URLSearchParams = open(INCIDENTS);
    expect(chipsIn(next)).toEqual({ selectedOwnerKeys: ["team:search"] });
    expect(next.get("incidents-table-filter")).toBe(dialog);
  });

  test("the search, the sort and the page are not remembered", () => {
    open(INCIDENTS);
    TableFilterUrlState.write(LIST.listKey, "view", { search: "INC-7" });
    pick(CHIPS);

    expect([...open(INCIDENTS).keys()]).toEqual(["incidents-table-facets"]);
  });

  test("a page's own parameter that narrows the list is remembered with it", () => {
    const list: RememberedList = {
      listKey: "active-incidents-table",
      pageParams: ["view"],
    };
    const page: string = "/dashboard/active-incidents";

    open(page, list);
    window.history.replaceState(null, "", `${page}?view=waiting-for-you`);
    RememberedFilters.remember(list.listKey);

    expect(open(page, list).get("view")).toBe("waiting-for-you");
    expect(open(`${page}?view=not-acknowledged`, list).get("view")).toBe(
      "not-acknowledged",
    );
  });

  test("a list whose page does not remember is left alone", () => {
    window.history.replaceState(null, "", INCIDENTS);
    pick(CHIPS);

    expect(open(INCIDENTS).toString()).toBe("");
  });

  test("with nobody signed in, nothing is remembered", () => {
    localStorage.clear();
    open(INCIDENTS);
    pick(CHIPS);

    expect(localStorage.length).toBe(0);
  });

  test("a browser that lets nothing be read or kept opens the whole list, as ever", () => {
    open(INCIDENTS);
    pick(CHIPS);

    for (const method of ["getItem", "setItem", "removeItem"] as const) {
      jest.spyOn(Storage.prototype, method).mockImplementation(() => {
        throw new Error("The user denied access to storage.");
      });
    }

    expect(open(INCIDENTS).toString()).toBe("");
    expect((): void => {
      pick(CHIPS);
      pick(null);
    }).not.toThrow();
  });

  test("somebody whose id cannot be read opens the whole list", () => {
    open(INCIDENTS);
    pick(CHIPS);

    jest.spyOn(UserUtil, "getUserId").mockImplementation(() => {
      throw new Error("The user id cookie cannot be read.");
    });

    expect(open(INCIDENTS).toString()).toBe("");
  });

  test.each([
    ["text", "not an object"],
    ["a list", JSON.stringify(["incidents-table-facets"])],
    [
      "a value that is no text",
      JSON.stringify({ "incidents-table-facets": 7 }),
    ],
    ["another list's", JSON.stringify({ "alerts-table-facets": "{}" })],
  ])(
    "something else under the key (%s) opens the whole list",
    (_name: string, stored: string) => {
      open(INCIDENTS);
      pick(CHIPS);

      const key: string = Object.keys(localStorage).find(
        (each: string): boolean => {
          return each.startsWith("oneuptime.list.filters:");
        },
      )!;
      localStorage.setItem(key, stored);

      expect(open(INCIDENTS).toString()).toBe("");
    },
  );

  test("signing out forgets what this person set", () => {
    open(INCIDENTS);
    pick(CHIPS);
    leave();
    UserUtil.clear();
    signIn(MORGAN);

    expect(open(INCIDENTS).toString()).toBe("");
  });
});
