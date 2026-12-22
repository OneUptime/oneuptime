import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  TABLE_VIEW_SEARCH_KEY,
  TABLE_VIEW_SHARED_KEY,
} from "../../../Types/TableView/TableViewState";
import TableView from "../../../Models/DatabaseModels/TableView";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import TableViewElement from "../../../UI/Components/ModelTable/TableView";

const CALLER_USER_ID: string = "c1d2e3f4-a5b6-4c7d-8e9f-0a1b2c3d4e5f";
const OTHER_USER_ID: string = "d2e3f4a5-b6c7-4d8e-9f0a-1b2c3d4e5f6a";
const PROJECT_ID: string = "e6c4b9a0-1a2b-4c3d-8e5f-6a7b8c9d0e1f";
const PERSONAL_VIEW_ID: string = "a1b2c3d4-0001-4000-8000-000000000001";
const SHARED_VIEW_ID: string = "a1b2c3d4-0002-4000-8000-000000000002";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const deleteItemMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

let activePermissions: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectMember,
];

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
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>) => {
        return createOrUpdateMock(...args);
      },
      updateById: (...args: Array<unknown>) => {
        return updateByIdMock(...args);
      },
      deleteItem: (...args: Array<unknown>) => {
        return deleteItemMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<unknown>) => {
        return toastSuccessMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID(PROJECT_ID);
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return new ObjectID(CALLER_USER_ID);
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
        return activePermissions;
      },
      getProjectPermissions: () => {
        return {
          permissions: activePermissions.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              _type: "UserPermission",
            } as UserPermission;
          }),
        };
      },
      getGlobalPermissions: () => {
        return null;
      },
    },
  };
});

function makeView(data: {
  id: string;
  name: string;
  createdByUserId: string;
  shared?: boolean;
}): TableView {
  const view: TableView = new TableView();
  view._id = data.id;
  view.name = data.name;
  view.tableId = "monitors-table";
  view.createdByUserId = new ObjectID(data.createdByUserId);
  view.query = {};
  view.sort = {};
  view.itemsOnPage = 10;
  if (data.shared) {
    view.facets = { [TABLE_VIEW_SHARED_KEY]: true };
  }
  return view;
}

describe("Saved Views sharing, Update Current View, and search persistence (#11678)", () => {
  beforeEach(() => {
    activePermissions = [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
      Permission.ProjectMember,
    ];
    getListMock.mockReset();
    getItemMock.mockReset();
    createOrUpdateMock.mockReset();
    updateByIdMock.mockReset();
    deleteItemMock.mockReset();
    toastSuccessMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  test("splits Personal Views and Project Views and hides edit/delete/update on shared views for non-admins", async () => {
    const personalView: TableView = makeView({
      id: PERSONAL_VIEW_ID,
      name: "My Alerts",
      createdByUserId: CALLER_USER_ID,
    });
    const sharedView: TableView = makeView({
      id: SHARED_VIEW_ID,
      name: "Team Oncall",
      createdByUserId: OTHER_USER_ID,
      shared: true,
    });

    getListMock.mockResolvedValue({
      data: [personalView, sharedView],
      count: 2,
      skip: 0,
      limit: 100,
    } as never);

    render(
      <TableViewElement<Monitor>
        tableId="monitors-table"
        tableView={sharedView}
        currentItemsOnPage={25}
        currentQuery={{ name: "api" }}
        currentSortBy="createdAt"
        currentSortOrder={SortOrder.Descending}
        currentSearchText="checkout"
        onViewChange={() => {}}
      />,
    );

    const trigger: HTMLElement = await screen.findByRole("button", {
      name: "Saved view: Team Oncall",
    });

    fireEvent.click(trigger);

    const menu: HTMLElement = screen.getByRole("menu");

    expect(within(menu).getByText(/Personal Views/i)).toBeInTheDocument();
    expect(within(menu).getByText(/Project Views/i)).toBeInTheDocument();

    // Non-admin can rename/delete their own personal view...
    expect(
      within(menu).getByRole("menuitem", { name: "Rename view My Alerts" }),
    ).toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", { name: "Delete view My Alerts" }),
    ).toBeInTheDocument();

    // ...but cannot rename, delete, or update in place a project-shared view.
    expect(
      within(menu).queryByRole("menuitem", {
        name: "Rename view Team Oncall",
      }),
    ).toBeNull();
    expect(
      within(menu).queryByRole("menuitem", {
        name: "Delete view Team Oncall",
      }),
    ).toBeNull();
    expect(
      within(menu).queryByRole("menuitem", { name: "Update Current View" }),
    ).toBeNull();

    // Save as New View is still available for the member, without the Share toggle.
    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Save as New View" }),
    );
    const dialog: HTMLElement = await screen.findByRole("dialog");

    await within(dialog).findByPlaceholderText("Name of the view");
    expect(within(dialog).queryByText("Share with project")).toBeNull();
  });

  test("Update Current View updates the active view in place with searchText, labelIds, query, and sort", async () => {
    const personalView: TableView = makeView({
      id: PERSONAL_VIEW_ID,
      name: "Checkout Monitors",
      createdByUserId: CALLER_USER_ID,
    });

    getListMock.mockResolvedValue({
      data: [personalView],
      count: 1,
      skip: 0,
      limit: 100,
    } as never);
    updateByIdMock.mockResolvedValue({} as never);

    const onViewChange: MockFunction = getJestMockFunction();

    render(
      <TableViewElement<Monitor>
        tableId="monitors-table"
        tableView={personalView}
        currentItemsOnPage={50}
        currentQuery={{ disableActiveMonitoring: false }}
        currentSortBy="name"
        currentSortOrder={SortOrder.Ascending}
        currentSearchText="checkout"
        currentSearchLabelIds={["label-prod"]}
        currentFacetState={{ owner: ["user-1"] }}
        onViewChange={(view: TableView | null) => {
          onViewChange(view);
        }}
      />,
    );

    const trigger: HTMLElement = await screen.findByRole("button", {
      name: "Saved view: Checkout Monitors",
    });

    fireEvent.click(trigger);

    fireEvent.click(
      screen.getByRole("menuitem", { name: "Update Current View" }),
    );

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    const updateArg: {
      id: ObjectID;
      data: Record<string, unknown>;
    } = updateByIdMock.mock.calls[0]![0] as {
      id: ObjectID;
      data: Record<string, unknown>;
    };

    expect(updateArg.id.toString()).toBe(PERSONAL_VIEW_ID);
    expect(updateArg.data["itemsOnPage"]).toBe(50);
    expect(updateArg.data["query"]).toEqual({ disableActiveMonitoring: false });
    expect(updateArg.data["sort"]).toEqual({ name: SortOrder.Ascending });
    expect(updateArg.data["facets"]).toEqual({
      owner: ["user-1"],
      [TABLE_VIEW_SEARCH_KEY]: {
        text: "checkout",
        labelIds: ["label-prod"],
      },
    });
    await waitFor(() => {
      expect(toastSuccessMock).toHaveBeenCalledTimes(1);
      expect(getListMock).toHaveBeenCalledTimes(2);
    });
    expect(onViewChange).not.toHaveBeenCalled();
  });

  test("Project Admin sees Share with project toggle and can manage Project Views", async () => {
    activePermissions = [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
      Permission.ProjectAdmin,
    ];

    const sharedView: TableView = makeView({
      id: SHARED_VIEW_ID,
      name: "Team Oncall",
      createdByUserId: OTHER_USER_ID,
      shared: true,
    });

    getListMock.mockResolvedValue({
      data: [sharedView],
      count: 1,
      skip: 0,
      limit: 100,
    } as never);

    const element: ReactElement = (
      <TableViewElement<Monitor>
        tableId="monitors-table"
        tableView={sharedView}
        currentItemsOnPage={10}
        currentQuery={{}}
        currentSortBy={null}
        currentSortOrder={null}
        currentSearchText="prod"
        onViewChange={() => {}}
      />
    );

    render(element);

    const trigger: HTMLElement = await screen.findByRole("button", {
      name: "Saved view: Team Oncall",
    });

    fireEvent.click(trigger);

    const menu: HTMLElement = screen.getByRole("menu");

    expect(
      within(menu).getByRole("menuitem", { name: "Rename view Team Oncall" }),
    ).toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", { name: "Delete view Team Oncall" }),
    ).toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", { name: "Update Current View" }),
    ).toBeInTheDocument();

    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Save as New View" }),
    );
    const dialog: HTMLElement = await screen.findByRole("dialog");

    expect(
      await within(dialog).findByText("Share with project"),
    ).toBeInTheDocument();
  });

  test("treats active inline search or non-default sort as savable state", async () => {
    getListMock.mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 100,
    } as never);

    render(
      <TableViewElement<Monitor>
        tableId="monitors-table"
        tableView={null}
        currentItemsOnPage={10}
        currentQuery={{}}
        currentSortBy={null}
        currentSortOrder={null}
        currentSearchText="latency"
        onViewChange={() => {}}
      />,
    );

    const trigger: HTMLElement = await screen.findByRole("button", {
      name: "Saved Views",
    });

    fireEvent.click(trigger);

    expect(
      screen.getByRole("menuitem", { name: "Save as New View" }),
    ).toBeInTheDocument();
  });
});
