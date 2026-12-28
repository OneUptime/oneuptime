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
import React, { ReactElement, useState } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

configure({ asyncUtilTimeout: 15000 });

/*
 * #12703: CLEAR ALL OVER THE CHIPS, WITH A SAVED VIEW PICKED.
 *
 * On a list with Saved Views (Incidents, Alerts, Monitors...), a view was
 * picked and "Clear all" pressed over its chips: every chip emptied, the
 * list showed every row, and the view's button went on naming the view as
 * if nothing had moved. The view stays picked, as it does through every
 * change on the table - Update Current View keeps the change - and its
 * button now says the table has unsaved changes; Discard Changes puts the
 * view's chips back.
 *
 * These drive the real chip bar and its state (useResourceOwners), wired
 * to the real saved view control as every list wires them: the chips'
 * state is what the control compares, and a view picked is put back on the
 * chips through restoreFacetState, as BaseModelTable does.
 */

const getListMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();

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
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      deleteItem: (): Promise<void> => {
        return Promise.resolve();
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

jest.mock("../../../UI/Utils/Permission", () => {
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

import useResourceOwners, {
  ResourceFacet,
  UseResourceOwnersResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/useResourceOwners";
import TableViewElement from "../../../UI/Components/ModelTable/TableView";
import TableView from "../../../Models/DatabaseModels/TableView";
import Incident from "../../../Models/DatabaseModels/Incident";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import { getTableViewFacetSelections } from "../../../Types/TableView/TableViewState";

const VIEW_ID: string = "a1b2c3d4-0001-4000-8000-000000000001";

const STATUS_FACET: ResourceFacet = {
  key: "status",
  label: "Status",
  isMultiSelect: true,
  options: [
    { value: "open", label: "Open" },
    { value: "acknowledged", label: "Acknowledged" },
    { value: "resolved", label: "Resolved" },
  ],
};

const SEVERITY_FACET: ResourceFacet = {
  key: "severity",
  label: "Severity",
  isMultiSelect: true,
  options: [
    { value: "critical", label: "Critical" },
    { value: "minor", label: "Minor" },
  ],
};

// "Still open, critical": two chips, as a view saved from the bar keeps them.
const VIEW_FACETS: JSONObject = {
  selectedOwnerKeys: [],
  selectedLabelIds: [],
  facetSelections: {
    status: ["open", "acknowledged"],
    severity: ["critical"],
  },
  ownerOperator: "is",
  labelOperator: "is",
  facetOperators: {},
};

// The view's chips as the server holds them: Update Current View changes them.
let storedFacets: JSONObject = VIEW_FACETS;

const makeView: () => TableView = (): TableView => {
  const view: TableView = new TableView();
  view.id = new ObjectID(VIEW_ID);
  view.name = "Still open, critical";
  view.tableId = "incidents-table";
  view.query = {};
  view.sort = {};
  view.itemsOnPage = 10;
  view.facets = storedFacets;
  return view;
};

/*
 * A list as every list with chips and Saved Views is wired: the chips'
 * state is the saved view's facet state, and a view picked goes back on
 * the chips.
 */
const ChipsAndSavedViews: () => ReactElement = (): ReactElement => {
  const owners: UseResourceOwnersResult<Incident> = useResourceOwners<Incident>(
    {
      showOwnerFacet: false,
      showLabelsFacet: false,
      extraFacets: [STATUS_FACET, SEVERITY_FACET],
    },
  );
  const [tableView, setTableView] = useState<TableView | null>(null);

  return (
    <div>
      {owners.filterBar}
      <TableViewElement<Incident>
        tableId="incidents-table"
        tableView={tableView}
        currentQuery={{}}
        currentSortBy={null}
        currentSortOrder={null}
        currentItemsOnPage={10}
        currentFacetState={owners.facetSaveState}
        onViewChange={(view: TableView | null) => {
          setTableView(view);
          owners.restoreFacetState(
            view ? getTableViewFacetSelections(view) : null,
          );
        }}
      />
    </div>
  );
};

const click: (element: HTMLElement) => Promise<void> = async (
  element: HTMLElement,
): Promise<void> => {
  await act(async () => {
    fireEvent.click(element);
  });
};

const viewButton: () => HTMLElement = (): HTMLElement => {
  return screen.getByRole("button", {
    name: "Saved view: Still open, critical",
  });
};

const unsavedChangesDot: () => HTMLElement | null = (): HTMLElement | null => {
  return screen.queryByTestId("table-view-unsaved-changes");
};

// The chip's button, by what it says: "Status" alone when nothing is picked.
const chip: (label: string) => HTMLElement = (label: string): HTMLElement => {
  return screen.getByRole("button", {
    name: new RegExp(`^${label}(?:$| ·)`),
  });
};

const pickTheView: () => Promise<void> = async (): Promise<void> => {
  render(<ChipsAndSavedViews />);

  await click(await screen.findByRole("button", { name: "Saved Views" }));
  await click(
    await screen.findByRole("menuitem", { name: "Still open, critical" }),
  );

  await screen.findByRole("button", {
    name: "Saved view: Still open, critical",
  });
};

describe("Clear all over the chips, with a saved view picked (#12703)", () => {
  beforeEach(() => {
    getListMock.mockReset();
    updateByIdMock.mockReset();

    getListMock.mockImplementation((options: unknown): unknown => {
      const modelType: unknown = (options as { modelType?: unknown }).modelType;

      if (modelType === TableView) {
        return Promise.resolve({
          data: [makeView()],
          count: 1,
          skip: 0,
          limit: 100,
        });
      }

      return Promise.resolve({ data: [], count: 0, skip: 0, limit: 100 });
    });
    storedFacets = VIEW_FACETS;
    updateByIdMock.mockImplementation((options: unknown): unknown => {
      storedFacets = (options as { data: JSONObject }).data[
        "facets"
      ] as JSONObject;
      return Promise.resolve({});
    });
  });

  afterEach(() => {
    cleanup();
  });

  test("a view picked lights its chips, and its button has nothing more to say", async () => {
    await pickTheView();

    expect(chip("Status").textContent).toContain("Open");
    expect(chip("Severity").textContent).toContain("Critical");
    expect(unsavedChangesDot()).toBeNull();
    expect(viewButton()).toHaveAttribute(
      "title",
      "Saved view: Still open, critical",
    );
  });

  test("Clear all empties the chips, keeps the view picked, and the button says the table has unsaved changes", async () => {
    await pickTheView();

    await click(screen.getByTestId("facet-filter-bar-clear-all"));

    await waitFor(() => {
      expect(screen.queryByTestId("facet-filter-bar-clear-all")).toBeNull();
    });
    expect(viewButton()).toBeInTheDocument();
    expect(unsavedChangesDot()).not.toBeNull();
    expect(viewButton()).toHaveAttribute(
      "title",
      "Saved view: Still open, critical (unsaved changes)",
    );
    expect(viewButton()).toHaveAccessibleDescription("Unsaved changes");
  });

  test("one chip cleared with its own ×: the same unsaved changes", async () => {
    await pickTheView();

    await click(screen.getByRole("button", { name: "Clear Severity filter" }));

    expect(chip("Status").textContent).toContain("Open");
    expect(unsavedChangesDot()).not.toBeNull();

    // And the last one: where Clear all ends.
    await click(screen.getByRole("button", { name: "Clear Status filter" }));

    expect(unsavedChangesDot()).not.toBeNull();
  });

  test("Discard Changes puts the view's chips back", async () => {
    await pickTheView();

    await click(screen.getByTestId("facet-filter-bar-clear-all"));
    expect(unsavedChangesDot()).not.toBeNull();

    await click(viewButton());
    await click(screen.getByRole("menuitem", { name: "Discard Changes" }));

    await waitFor(() => {
      expect(chip("Status").textContent).toContain("Open");
    });
    expect(chip("Severity").textContent).toContain("Critical");
    expect(unsavedChangesDot()).toBeNull();
  });

  test("Update Current View keeps the cleared chips as the view", async () => {
    await pickTheView();

    await click(screen.getByRole("button", { name: "Clear Severity filter" }));

    await click(viewButton());
    await click(screen.getByRole("menuitem", { name: "Update Current View" }));

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    const saved: JSONObject = (
      updateByIdMock.mock.calls[0]![0] as { data: JSONObject }
    ).data["facets"] as JSONObject;

    expect(
      (saved["facetSelections"] as JSONObject)["status"] as Array<string>,
    ).toEqual(expect.arrayContaining(["open", "acknowledged"]));
    expect(
      ((saved["facetSelections"] as JSONObject)["severity"] as
        | Array<string>
        | undefined) || [],
    ).toEqual([]);

    await waitFor(() => {
      expect(unsavedChangesDot()).toBeNull();
    });
  });
});
