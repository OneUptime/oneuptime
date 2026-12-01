import "@testing-library/jest-dom";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * Contract under test - the Resources tab of a status page.
 *
 * Two things are being held here at once.
 *
 * The first is the counting invariant from issue #3042. The tab used to render
 * one ModelTable per group, eagerly; a status page with 1506 groups mounted
 * 1506 tables and fired 1506 list requests as soon as the tab opened, and the
 * reporter watched the browser climb past a gigabyte and then fail. The
 * explorer that replaced it loads exactly one group at a time, so the number of
 * requests is fixed no matter how large the hierarchy is - and, unlike the tree
 * that came before it, opening a branch in the navigator costs nothing at all,
 * because opening is not the same act as selecting.
 *
 * The second is that the group being edited is edited in one place: one header
 * naming it, one row of buttons acting on it, one list of its monitors in the
 * order visitors see them. There is no table card nested inside a row of
 * another tree any more, and no way for two groups to be half open at once.
 *
 * ModelAPI is mocked at the module boundary and every call is recorded, so "did
 * not fetch" is asserted directly rather than inferred from the DOM.
 */

const PROJECT_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194162001";
const STATUS_PAGE_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194162002";

jest.mock("Common/UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      /*
       * Referenced from inside the function body rather than captured when the
       * factory runs: jest.mock is hoisted above the imports, so ObjectID is
       * only bound by the time anything actually calls this.
       */
      getLastParamAsObjectID: () => {
        return new ObjectID(STATUS_PAGE_ID);
      },
      getCurrentRoute: () => {
        return {
          toString: () => {
            return "/";
          },
        };
      },
      navigate: jest.fn(),
      getQueryStringByName: () => {
        return null;
      },
      setQueryStringByName: jest.fn(),
      getCurrentPath: () => {
        return "/";
      },
    },
  };
});

jest.mock("Common/UI/Utils/Permission", () => {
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

/*
 * Permissions come from two places: the model's own checks against the
 * permission list, and master admin. The permission list is mocked empty, so
 * this switch is what a test flips to look at the page as a viewer who may
 * read a status page but not restructure it.
 */
const mockIsMasterAdmin: jest.MockedFunction<any> = jest.fn(() => {
  return true;
});

jest.mock("Common/UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return mockIsMasterAdmin();
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

jest.mock("Common/UI/Utils/Translation", () => {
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

jest.mock("Common/UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID(PROJECT_ID);
      },
      getCurrentProject: () => {
        return null;
      },
    },
  };
});

/*
 * The resource form is a multi step ModelForm that fetches its own dropdown
 * options. Nothing in this suite is about the form's contents - only about
 * which modal a button opens - so it is reduced to its title.
 */
const mockModelFormModalProps: Array<any> = [];

jest.mock("Common/UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (props: { title: string }) => {
      /*
       * Recorded so a test can drive the callbacks a real submit would fire -
       * which is the only way to reach what the page does AFTER a group is
       * written, and that is the half of the merge worth proving.
       */
      mockModelFormModalProps.push(props);

      return React.createElement(
        "div",
        { "data-testid": "model-form-modal" },
        props.title,
      );
    },
  };
});

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: jest.fn(),
      count: jest.fn(),
      deleteItem: jest.fn(),
      updateById: jest.fn(),
      moveInList: jest.fn(),
    },
  };
});

import StatusPageResources from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/Resources";
import BasicForm from "../../../UI/Components/Forms/BasicForm";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import StatusPageGroupViewMode from "../../../Types/StatusPage/StatusPageGroupViewMode";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import { MemoryRouter } from "react-router-dom";
import {
  getByTextOutsideFoldedHeaders,
  hasSetChip,
  listedNames,
  setChips,
} from "../../UI/Components/FoldedSection/FoldedSectionQueries";

const mockGetList: jest.MockedFunction<any> =
  ModelAPI.getList as unknown as jest.MockedFunction<any>;
const mockUpdateById: jest.MockedFunction<any> =
  ModelAPI.updateById as unknown as jest.MockedFunction<any>;
const mockDeleteItem: jest.MockedFunction<any> =
  ModelAPI.deleteItem as unknown as jest.MockedFunction<any>;
const mockMoveInList: jest.MockedFunction<any> =
  ModelAPI.moveInList as unknown as jest.MockedFunction<any>;

interface GetListCall {
  modelType: unknown;
  query: Record<string, any>;
}

interface MakeGroupData {
  id: string;
  name: string;
  parentId?: string | undefined;
  order?: number | undefined;
  viewMode?: StatusPageGroupViewMode | undefined;
  /*
   * The three settings that change what a visitor sees and are otherwise only
   * visible three steps into the group form. The pane header is the only place
   * they surface now, so a fixture has to be able to carry them.
   */
  description?: string | undefined;
  isExpandedByDefault?: boolean | undefined;
  showUptimePercent?: boolean | undefined;
}

type MakeGroupFunction = (data: MakeGroupData) => StatusPageGroup;

const makeGroup: MakeGroupFunction = (data: MakeGroupData): StatusPageGroup => {
  const group: StatusPageGroup = new StatusPageGroup();
  group._id = data.id;
  group.name = data.name;
  group.order = data.order === undefined ? 1 : data.order;

  if (data.parentId) {
    group.parentStatusPageGroupId = new ObjectID(data.parentId);
  }

  if (data.viewMode) {
    group.viewMode = data.viewMode;
  }

  if (data.description !== undefined) {
    group.description = data.description;
  }

  if (data.isExpandedByDefault !== undefined) {
    group.isExpandedByDefault = data.isExpandedByDefault;
  }

  if (data.showUptimePercent !== undefined) {
    group.showUptimePercent = data.showUptimePercent;
  }

  return group;
};

type MakeResourceFunction = (data: {
  id: string;
  groupId?: string | undefined;
  order?: number | undefined;
  monitorName?: string | undefined;
  displayName?: string | undefined;
  rowAxisValue?: string | undefined;
  columnAxisValue?: string | undefined;
}) => StatusPageResource;

const makeResource: MakeResourceFunction = (data: {
  id: string;
  groupId?: string | undefined;
  order?: number | undefined;
  monitorName?: string | undefined;
  displayName?: string | undefined;
  rowAxisValue?: string | undefined;
  columnAxisValue?: string | undefined;
}): StatusPageResource => {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = data.id;
  resource.order = data.order === undefined ? 1 : data.order;

  if (data.groupId) {
    resource.statusPageGroupId = new ObjectID(data.groupId);
  }

  if (data.monitorName) {
    const monitor: Monitor = new Monitor();
    monitor._id = `monitor-${data.id}`;
    monitor.name = data.monitorName;
    resource.monitor = monitor;
  }

  if (data.displayName) {
    resource.displayName = data.displayName;
  }

  if (data.rowAxisValue) {
    resource.rowAxisValue = data.rowAxisValue;
  }

  if (data.columnAxisValue) {
    resource.columnAxisValue = data.columnAxisValue;
  }

  return resource;
};

/* Corporate › Region 1000 › Market 1001, plus a grid group beside them. */
const CORPORATE_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194163001";
const REGION_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194163002";
const MARKET_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194163003";
const GRID_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194163004";

type BuildHierarchyFunction = () => Array<StatusPageGroup>;

const buildHierarchy: BuildHierarchyFunction = (): Array<StatusPageGroup> => {
  const grid: StatusPageGroup = makeGroup({
    id: GRID_ID,
    name: "Grid Group",
    order: 4,
    viewMode: StatusPageGroupViewMode.Grid,
  });
  grid.rowAxisValues = "Auth, API";
  grid.columnAxisValues = "US-East, EU-West";
  grid.rowAxisLabel = "Service";
  grid.columnAxisLabel = "Region";

  return [
    makeGroup({ id: CORPORATE_ID, name: "Corporate", order: 1 }),
    makeGroup({
      id: REGION_ID,
      name: "Region 1000",
      parentId: CORPORATE_ID,
      order: 2,
    }),
    makeGroup({
      id: MARKET_ID,
      name: "Market 1001",
      parentId: REGION_ID,
      order: 3,
    }),
    grid,
  ];
};

type SetUpApiFunction = (data: {
  groups: Array<StatusPageGroup>;
  resources?: Array<StatusPageResource> | undefined;
  resourceTotalCount?: number | undefined;
}) => Array<GetListCall>;

const setUpApi: SetUpApiFunction = (data: {
  groups: Array<StatusPageGroup>;
  resources?: Array<StatusPageResource> | undefined;
  resourceTotalCount?: number | undefined;
}): Array<GetListCall> => {
  const calls: Array<GetListCall> = [];
  const resources: Array<StatusPageResource> = data.resources || [];

  mockGetList.mockImplementation(async (callData: any): Promise<any> => {
    calls.push({ modelType: callData.modelType, query: callData.query || {} });

    if (callData.modelType === StatusPageGroup) {
      /*
       * A fresh array every time, the way a real response is. Handing back the
       * identical instance the page is already holding makes setGroups a no-op
       * that React drops, so a test that mutated the fixture would be reading
       * its own mutation rather than proving the page re-read anything.
       */
      return {
        data: [...data.groups],
        count: data.groups.length,
        skip: 0,
        limit: data.groups.length,
      };
    }

    const isGroupScoped: boolean = Object.prototype.hasOwnProperty.call(
      callData.query || {},
      "statusPageGroupId",
    );

    if (!isGroupScoped) {
      return {
        data: [...resources],
        count:
          data.resourceTotalCount === undefined
            ? resources.length
            : data.resourceTotalCount,
        skip: 0,
        limit: resources.length,
      };
    }

    const wantedGroupId: string | null = callData.query.statusPageGroupId
      ? callData.query.statusPageGroupId.toString()
      : null;

    const inGroup: Array<StatusPageResource> = resources.filter(
      (resource: StatusPageResource) => {
        return (
          (resource.statusPageGroupId?.toString() || null) === wantedGroupId
        );
      },
    );

    return {
      data: inGroup,
      count: inGroup.length,
      skip: 0,
      limit: inGroup.length,
    };
  });

  mockUpdateById.mockImplementation(async (): Promise<any> => {
    return {};
  });

  mockDeleteItem.mockImplementation(async (): Promise<any> => {
    return {};
  });

  mockMoveInList.mockImplementation(async (): Promise<any> => {
    return { changedRows: [] };
  });

  return calls;
};

type GroupCallsFunction = (calls: Array<GetListCall>) => Array<GetListCall>;

const groupCalls: GroupCallsFunction = (
  calls: Array<GetListCall>,
): Array<GetListCall> => {
  return calls.filter((call: GetListCall) => {
    return call.modelType === StatusPageGroup;
  });
};

type ResourceCallsFunction = (calls: Array<GetListCall>) => Array<GetListCall>;

const resourceCalls: ResourceCallsFunction = (
  calls: Array<GetListCall>,
): Array<GetListCall> => {
  return calls.filter((call: GetListCall) => {
    return call.modelType === StatusPageResource;
  });
};

/*
 * The per-selection fetches - everything except the one pass over all resources
 * that builds the count badges, which deliberately does not filter by group.
 */
type ScopedResourceCallsFunction = (
  calls: Array<GetListCall>,
) => Array<GetListCall>;

const scopedResourceCalls: ScopedResourceCallsFunction = (
  calls: Array<GetListCall>,
): Array<GetListCall> => {
  return resourceCalls(calls).filter((call: GetListCall) => {
    return Object.prototype.hasOwnProperty.call(
      call.query,
      "statusPageGroupId",
    );
  });
};

type SelectedGroupIdsFunction = (calls: Array<GetListCall>) => Array<string>;

const selectedGroupIds: SelectedGroupIdsFunction = (
  calls: Array<GetListCall>,
): Array<string> => {
  return scopedResourceCalls(calls).map((call: GetListCall) => {
    return call.query["statusPageGroupId"]
      ? call.query["statusPageGroupId"].toString()
      : "ungrouped";
  });
};

type RenderPageFunction = () => ReturnType<typeof render>;

const renderPage: RenderPageFunction = (): ReturnType<typeof render> => {
  const project: Project = new Project();
  project._id = PROJECT_ID;
  project.name = "Test Project";

  return render(
    <MemoryRouter>
      <StatusPageResources
        pageRoute={new Route("/dashboard/status-pages")}
        currentProject={project}
        hasPaymentMethod={true}
      />
    </MemoryRouter>,
  );
};

/*
 * The page settles over several commits - groups and counts arrive, the initial
 * selection is chosen, and the pane fetches whatever it landed on. React 18
 * flushes a passive effect at the next act boundary rather than with the commit
 * that scheduled it, so a "how many requests were made" assertion taken the
 * instant a group name appears would be reading a half finished page.
 */
type FlushEffectsFunction = () => Promise<void>;

const flushEffects: FlushEffectsFunction = async (): Promise<void> => {
  for (let index: number = 0; index < 6; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
};

type NavigatorRowsFunction = () => Array<HTMLElement>;

const navigatorRows: NavigatorRowsFunction = (): Array<HTMLElement> => {
  return screen.queryAllByTestId("status-page-resource-navigator-row");
};

type FindNavigatorRowFunction = (name: string) => HTMLElement | undefined;

/*
 * Group names show up twice once a group is selected - once in the navigator
 * and once as the pane's heading - so every assertion about the hierarchy is
 * made against the navigator's own rows rather than against the page.
 */
const findNavigatorRow: FindNavigatorRowFunction = (
  name: string,
): HTMLElement | undefined => {
  return navigatorRows().find((row: HTMLElement) => {
    return (row.textContent || "").includes(name);
  });
};

type NavigatorRowByNameFunction = (name: string) => HTMLElement;

const navigatorRowByName: NavigatorRowByNameFunction = (
  name: string,
): HTMLElement => {
  const found: HTMLElement | undefined = findNavigatorRow(name);

  if (!found) {
    throw new Error(`No navigator row called ${name} is on screen`);
  }

  return found;
};

type WaitForSettledFunction = () => Promise<void>;

/*
 * Nothing on this page is loading any more: not the groups, not the counts, and
 * not the selected group's resources. The pane mounts only once the initial
 * selection is chosen, and then fetches, so "the navigator has rows" is several
 * commits short of "the page is ready to be asserted against".
 */
const waitForSettled: WaitForSettledFunction = async (): Promise<void> => {
  await waitFor(
    () => {
      expect(screen.queryAllByRole("status", { name: "Loading" }).length).toBe(
        0,
      );
    },
    /*
     * Longer than the default second: this suite renders hierarchies of
     * fifteen hundred groups, and a machine busy with the rest of the test run
     * takes its time over them.
     */
    { timeout: 15000 },
  );

  await flushEffects();
};

type WaitForExplorerFunction = () => Promise<void>;

/*
 * The tab settles over several commits: the groups arrive, the navigator is
 * drawn, the initial selection is chosen from the counts, and only then does
 * the pane mount and fetch. Every test starts from the settled page.
 */
const waitForExplorer: WaitForExplorerFunction = async (): Promise<void> => {
  await waitFor(
    () => {
      expect(navigatorRows().length).toBeGreaterThan(0);
    },
    { timeout: 15000 },
  );

  await waitForSettled();
};

type SelectGroupFunction = (name: string) => Promise<void>;

/*
 * Selecting remounts the pane on the new group, which then fetches, so every
 * selection is followed by waiting for that fetch to land.
 */
const selectGroup: SelectGroupFunction = async (
  name: string,
): Promise<void> => {
  fireEvent.click(
    within(navigatorRowByName(name)).getByTestId(
      "status-page-resource-navigator-select",
    ),
  );

  await waitForSettled();
};

/* The id a group created during a test comes back with. */
const NEW_GROUP_ID: string = "0198c8ec-2a1d-7f0c-9e75-384194163099";

type LastFormModalFunction = () => any;

/*
 * The form that is currently open. Only one is ever mounted, so the last props
 * recorded are its props.
 */
const lastFormModal: LastFormModalFunction = (): any => {
  const props: any =
    mockModelFormModalProps[mockModelFormModalProps.length - 1];

  if (!props) {
    throw new Error("No form modal is open");
  }

  return props;
};

type OpenRowMenuFunction = (name: string) => Promise<void>;

/*
 * A navigator row's overflow menu. The cluster it lives in is revealed on hover
 * in a browser and is always in the DOM in jsdom, so the click is enough.
 */
const openRowMenu: OpenRowMenuFunction = async (
  name: string,
): Promise<void> => {
  fireEvent.click(
    within(navigatorRowByName(name)).getByTestId(
      "status-page-resource-navigator-more",
    ),
  );

  await flushEffects();
};

describe("Status Page > Resources", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    mockIsMasterAdmin.mockReturnValue(true);
    mockModelFormModalProps.length = 0;
    window.localStorage.clear();
  });

  /*
   * Show ID on a resource and on a group opens the dialog every table's Show
   * ID opens (ObjectID/RecordIdModal): the whole ID on a row of its own, a
   * copy button, and the way to the model's page in the API Reference. They
   * used to be a sentence with the ID at its end - "Status Page Resource ID:
   * ..." - and nothing to copy it with.
   */
  describe("Show ID", () => {
    type DialogFunction = () => HTMLElement;

    const dialog: DialogFunction = (): HTMLElement => {
      return screen.getByTestId("modal");
    };

    type FooterButtonNamesFunction = () => Array<string>;

    const footerButtonNames: FooterButtonNamesFunction = (): Array<string> => {
      return within(screen.getByTestId("modal-footer"))
        .getAllByRole("button")
        .map((button: HTMLElement): string => {
          return (button.textContent || "").trim();
        });
    };

    test("on a group, from its row in the navigator", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      await openRowMenu("Market 1001");

      fireEvent.click(
        within(screen.getByRole("menu")).getByRole("menuitem", {
          name: "Show ID",
        }),
      );
      await flushEffects();

      expect(screen.getByTestId("modal-title")).toHaveTextContent(
        "Market 1001 ID",
      );
      expect(screen.getByTestId("record-id-value").textContent).toBe(MARKET_ID);
      expect(dialog()).toHaveTextContent("ID of this Status Page Group:");
      expect(dialog()).not.toHaveTextContent("Status Page Group ID:");
      expect(footerButtonNames()).toEqual(["Close", "Go to API Docs"]);

      fireEvent.click(screen.getByRole("button", { name: "Go to API Docs" }));
      await flushEffects();

      const navigate: jest.Mock = Navigation.navigate as unknown as jest.Mock;
      const lastCall: Array<unknown> =
        navigate.mock.calls[navigate.mock.calls.length - 1] || [];

      expect(String(lastCall[0]).endsWith("/status-page-group")).toBe(true);
      expect(lastCall[1]).toEqual({ openInNewTab: true });
      expect(screen.queryByTestId("record-id-value")).toBeNull();
    });

    test("on the selected group, from the pane's Show group ID", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      await selectGroup("Region 1000");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-more"));
      await flushEffects();

      fireEvent.click(
        within(screen.getByRole("menu")).getByRole("menuitem", {
          name: "Show group ID",
        }),
      );
      await flushEffects();

      expect(screen.getByTestId("modal-title")).toHaveTextContent(
        "Region 1000 ID",
      );
      expect(screen.getByTestId("record-id-value").textContent).toBe(REGION_ID);

      fireEvent.click(screen.getByTestId("modal-footer-close-button"));
      await flushEffects();

      expect(screen.queryByTestId("record-id-value")).toBeNull();
    });

    test("on a resource in a list, from its row's ⋯", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({
            id: "0198c8ec-2a1d-7f0c-9e75-384194164001",
            groupId: MARKET_ID,
            monitorName: "Checkout API",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      fireEvent.click(
        await screen.findByTestId("status-page-resource-row-more"),
      );
      await flushEffects();

      fireEvent.click(
        within(screen.getByRole("menu")).getByRole("menuitem", {
          name: "Show ID",
        }),
      );
      await flushEffects();

      expect(screen.getByTestId("modal-title")).toHaveTextContent(
        "Checkout API ID",
      );
      expect(screen.getByTestId("record-id-value").textContent).toBe(
        "0198c8ec-2a1d-7f0c-9e75-384194164001",
      );
      expect(dialog()).toHaveTextContent("ID of this Status Page Resource:");
      expect(dialog()).not.toHaveTextContent("Status Page Resource ID:");
      expect(footerButtonNames()).toEqual(["Close", "Go to API Docs"]);

      fireEvent.keyDown(document, { key: "Escape" });
      await flushEffects();

      expect(screen.queryByTestId("record-id-value")).toBeNull();
    });
  });

  describe("opening the tab", () => {
    test("costs the same handful of requests on a 1506 group status page", async () => {
      const groups: Array<StatusPageGroup> = [];

      for (let index: number = 0; index < 1506; index++) {
        groups.push(
          makeGroup({
            id: `0198c8ec-2a1d-7f0c-9e75-38419417${index
              .toString()
              .padStart(4, "0")}`,
            name: `Group ${index}`,
            order: index,
          }),
        );
      }

      const calls: Array<GetListCall> = setUpApi({ groups: groups });

      renderPage();

      await waitForExplorer();

      /*
       * The bug was 1506 of these. One is the whole point of the explorer: the
       * pane loads the selection, and there is only ever one selection.
       */
      expect(scopedResourceCalls(calls).length).toBe(1);
      /* Groups, the one pass for the counts, and the selection. */
      expect(calls.length).toBe(3);
      /*
       * Rendering fifteen hundred groups in jsdom is legitimately slower than
       * jest's five second default. The number this test exists to hold is the
       * request count, not the clock.
       */
    }, 60000);

    test("draws the hierarchy in the navigator", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      expect(navigatorRowByName("Region 1000")).toBeInTheDocument();
      expect(navigatorRowByName("Market 1001")).toBeInTheDocument();
      expect(navigatorRowByName("Grid Group")).toBeInTheDocument();
    });

    test("opens on the uncategorized bucket when there are resources in it", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "loose", monitorName: "Loose Monitor" }),
        ],
      });

      renderPage();

      await waitForExplorer();

      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Top of page");
      expect(selectedGroupIds(calls)).toEqual(["ungrouped"]);
      expect(screen.getByText("Loose Monitor")).toBeInTheDocument();
    });

    /*
     * An empty pane beside a full navigator reads as a page that failed to
     * load.
     */
    test("opens on the first group when nothing is uncategorized", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({
            id: "a",
            groupId: CORPORATE_ID,
            monitorName: "Corporate Monitor",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Corporate");
      expect(selectedGroupIds(calls)).toEqual([CORPORATE_ID]);
    });

    test("a status page with no groups is one flat list and no navigator", async () => {
      setUpApi({
        groups: [],
        resources: [makeResource({ id: "a", monitorName: "Only Monitor" })],
      });

      renderPage();

      await waitForSettled();

      expect(screen.getByText("Only Monitor")).toBeInTheDocument();

      expect(
        screen.queryByTestId("status-page-resource-navigator"),
      ).not.toBeInTheDocument();
      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("All resources");
    });
  });

  describe("moving around the hierarchy", () => {
    test("selecting a group fetches that group and nothing else", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "loose", monitorName: "Loose Monitor" }),
          makeResource({
            id: "market",
            groupId: MARKET_ID,
            monitorName: "Market Monitor",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      const before: number = scopedResourceCalls(calls).length;

      await selectGroup("Market 1001");

      expect(screen.getByText("Market Monitor")).toBeInTheDocument();
      expect(scopedResourceCalls(calls).length).toBe(before + 1);
      expect(selectedGroupIds(calls).slice(-1)).toEqual([MARKET_ID]);
    });

    /*
     * The tree this replaced fetched a group the moment it was opened, so
     * looking inside a branch cost a request per group on the way down. Opening
     * and selecting are different acts now.
     */
    test("opening a branch in the navigator fetches nothing", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      const before: number = calls.length;

      /* Close Corporate, then open it again. */
      const disclosure: HTMLElement = within(
        navigatorRowByName("Corporate"),
      ).getByTestId("status-page-resource-navigator-disclosure");

      fireEvent.click(disclosure);
      await flushEffects();

      expect(findNavigatorRow("Region 1000")).toBeUndefined();

      fireEvent.click(
        within(navigatorRowByName("Corporate")).getByTestId(
          "status-page-resource-navigator-disclosure",
        ),
      );
      await flushEffects();

      expect(navigatorRowByName("Region 1000")).toBeInTheDocument();
      expect(calls.length).toBe(before);
    });

    test("a nested group says where it sits, and the path is clickable", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      const breadcrumb: HTMLElement = screen.getByTestId(
        "status-page-resource-panel-breadcrumb",
      );

      const steps: Array<HTMLElement> = within(breadcrumb).getAllByTestId(
        "status-page-resource-panel-breadcrumb-step",
      );

      expect(
        steps.map((step: HTMLElement) => {
          return step.textContent;
        }),
      ).toEqual(["Corporate", "Region 1000"]);

      fireEvent.click(steps[0]!);
      await waitForSettled();

      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Corporate");
    });

    test("finds a group by name and leaves its ancestors as context", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      fireEvent.change(
        screen.getByTestId("status-page-resource-group-search"),
        {
          target: { value: "Market" },
        },
      );

      await flushEffects();

      expect(navigatorRowByName("Market 1001")).toBeInTheDocument();
      expect(findNavigatorRow("Grid Group")).toBeUndefined();
      /* Its ancestors stay so the match has somewhere to sit. */
      expect(navigatorRowByName("Corporate")).toBeInTheDocument();
    });

    test("says so when a search matches nothing", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      fireEvent.change(
        screen.getByTestId("status-page-resource-group-search"),
        {
          target: { value: "nothing matches this" },
        },
      );

      await flushEffects();

      expect(
        screen.getByTestId("status-page-resource-navigator-empty"),
      ).toBeInTheDocument();
    });
  });

  describe("the counts beside each group", () => {
    test("show what a group holds, and what is further down when it holds none", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "a", groupId: MARKET_ID }),
          makeResource({ id: "b", groupId: MARKET_ID }),
          makeResource({ id: "c", groupId: REGION_ID }),
        ],
      });

      renderPage();

      await waitForExplorer();

      expect(
        within(navigatorRowByName("Market 1001")).getByTestId(
          "status-page-resource-navigator-count",
        ).textContent,
      ).toBe("2");

      /* Corporate holds nothing itself but three sit below it. */
      expect(
        within(navigatorRowByName("Corporate")).getByTestId(
          "status-page-resource-navigator-count",
        ).textContent,
      ).toBe("+3");
    });

    test("stay silent when the count pass came back truncated", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "a", groupId: MARKET_ID })],
        resourceTotalCount: 5000,
      });

      renderPage();

      await waitForExplorer();

      expect(
        screen.queryAllByTestId("status-page-resource-navigator-count").length,
      ).toBe(0);
    });
  });

  describe("the group's resources", () => {
    test("are listed by monitor, with the public name only when it differs", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({
            id: "a",
            monitorName: "High Node Disk Usage",
            displayName: "Disk",
          }),
          makeResource({
            id: "b",
            monitorName: "API",
            displayName: "API",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      expect(screen.getByText("High Node Disk Usage")).toBeInTheDocument();

      expect(screen.queryAllByTestId("status-page-resource-row").length).toBe(
        2,
      );

      /*
       * Each monitor's link is drawn by StatusPageResourceName: with
       * monitor groups off, its bare name on a line of its own that reads
       * the way it is written (no dir for an English name on this English
       * page), and the row says the whole name under the pointer.
       */
      const rowName: HTMLElement = screen
        .getAllByTestId("status-page-resource-row-name")
        .find((each: HTMLElement): boolean => {
          return each.textContent?.trim() === "High Node Disk Usage";
        })!;

      expect(rowName).toHaveAttribute("title", "High Node Disk Usage");
      expect(
        within(rowName).getByTestId("status-page-resource-name"),
      ).not.toHaveAttribute("dir");
      expect(
        within(rowName).getByRole("link", { name: "High Node Disk Usage" }),
      ).toBeInTheDocument();

      const displayNames: Array<HTMLElement> = screen.queryAllByTestId(
        "status-page-resource-row-display-name",
      );

      expect(displayNames.length).toBe(1);
      expect(displayNames[0]!.textContent).toContain("Disk");
      /*
       * A line of its own, read the way it is written (IsolatedLine): on
       * this English page an English name reads the page's way, with no
       * dir. Cut short on a right-to-left page, an English name keeps its
       * own start in view (StatusPageResourceNamesReadingDirection.test).
       */
      expect(displayNames[0]).not.toHaveAttribute("dir");
      expect(displayNames[0]).toHaveAttribute("title", "Disk");
      expect(displayNames[0]).toHaveClass("truncate");
    });

    test("offer somewhere to start when the group is empty", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      expect(screen.getByText("No monitors here yet")).toBeInTheDocument();
      expect(
        screen.getByTestId("status-page-resource-panel-empty-add"),
      ).toBeInTheDocument();
    });

    /*
     * The empty pane repeats the header's "Add Monitor". Both were filled
     * indigo buttons - two primary buttons for one action, a few inches apart.
     * The header's stays the primary one; the repeat is drawn plain, the way an
     * empty table repeats its Create button.
     */
    test("repeat the header's Add Monitor in the empty pane as a plain button", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      const header: HTMLElement = screen.getByTestId(
        "status-page-resource-panel-add",
      );
      const emptyState: HTMLElement = screen.getByTestId(
        "status-page-resource-panel-empty-add",
      );

      expect(header).toHaveClass("bg-indigo-600");
      expect(emptyState).toHaveTextContent("Add Monitor");
      expect(emptyState).toHaveClass("bg-white");
      expect(emptyState).not.toHaveClass("bg-indigo-600");
    });

    test("filter down to what was typed, in the pane rather than the navigator", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "a", monitorName: "API" }),
          makeResource({ id: "b", monitorName: "Database" }),
        ],
      });

      renderPage();

      await waitForExplorer();

      expect(screen.getByText("Database")).toBeInTheDocument();

      fireEvent.change(
        screen.getByTestId("status-page-resource-panel-search"),
        {
          target: { value: "data" },
        },
      );

      await flushEffects();

      expect(screen.queryAllByTestId("status-page-resource-row").length).toBe(
        1,
      );
      expect(screen.getByText("Database")).toBeInTheDocument();
    });

    test("a grid group opens into its matrix instead of a list", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "loose", monitorName: "Loose" }),
          makeResource({
            id: "grid-a",
            groupId: GRID_ID,
            monitorName: "Auth US",
            rowAxisValue: "Auth",
            columnAxisValue: "US-East",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Grid Group");

      expect(
        screen.getByTestId("status-page-resource-grid"),
      ).toBeInTheDocument();
      expect(
        screen.queryByTestId("status-page-resource-list"),
      ).not.toBeInTheDocument();
      expect(screen.getByText("Auth US")).toBeInTheDocument();
      expect(
        screen.getByTestId("status-page-resource-panel-grid-badge"),
      ).toBeInTheDocument();
    });

    /*
     * A grid chip carries what a list row does - edit, and a ⋯ with the id and
     * the removal - and the pane answers each the same way whichever of the two
     * it came from.
     */
    describe("a grid chip's ⋯", () => {
      type OpenGridChipMenuFunction = (name: string) => Promise<HTMLElement>;

      const openGridChipMenu: OpenGridChipMenuFunction = async (
        name: string,
      ): Promise<HTMLElement> => {
        const chip: HTMLElement = screen
          .queryAllByTestId("status-page-resource-grid-cell-item")
          .find((candidate: HTMLElement) => {
            return (candidate.textContent || "").includes(name);
          })!;

        fireEvent.click(
          within(chip).getByTestId("status-page-resource-grid-more"),
        );
        await flushEffects();

        return screen.getByRole("menu");
      };

      type SetUpGridFunction = () => Promise<void>;

      const setUpGrid: SetUpGridFunction = async (): Promise<void> => {
        setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "loose", monitorName: "Loose" }),
            makeResource({
              id: "grid-a",
              groupId: GRID_ID,
              monitorName: "Auth US",
              rowAxisValue: "Auth",
              columnAxisValue: "US-East",
            }),
            makeResource({
              id: "grid-b",
              groupId: GRID_ID,
              monitorName: "API EU",
              rowAxisValue: "API",
              columnAxisValue: "EU-West",
            }),
          ],
        });

        renderPage();

        await waitForExplorer();

        await selectGroup("Grid Group");
      };

      test("shows the id of the chip it was opened from", async () => {
        await setUpGrid();

        const menu: HTMLElement = await openGridChipMenu("API EU");

        fireEvent.click(
          within(menu).getByRole("menuitem", { name: "Show ID" }),
        );
        await flushEffects();

        /*
         * The Show ID dialog every table opens: titled after the resource,
         * the ID on a row of its own with a copy button.
         */
        expect(screen.getByTestId("modal-title")).toHaveTextContent(
          "API EU ID",
        );
        expect(screen.getByTestId("record-id-value").textContent).toBe(
          "grid-b",
        );
        expect(
          screen.getByRole("button", { name: "Copy ID to clipboard" }),
        ).toBeInTheDocument();
      });

      test("removing asks first, then deletes only that chip's resource", async () => {
        await setUpGrid();

        const menu: HTMLElement = await openGridChipMenu("API EU");

        fireEvent.click(
          within(menu).getByRole("menuitem", {
            name: "Remove from status page",
          }),
        );
        await flushEffects();

        expect(
          screen.getByText("Remove resource from status page"),
        ).toBeInTheDocument();
        expect(mockDeleteItem).not.toHaveBeenCalled();

        fireEvent.click(screen.getByText("Remove"));

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(1);
        });

        expect(mockDeleteItem.mock.calls[0]![0].id.toString()).toBe("grid-b");
      });
    });
  });

  describe("changing a group", () => {
    /*
     * A move is its own request since #9611: the resource takes the place of
     * the one it displaced, named by id (ModelAPI.moveInList), and the server
     * steps the rest of the group aside. A write of its `order` would place
     * it alone.
     */
    test("moving a resource up moves it to the place of the one it displaced", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "a", order: 1, monitorName: "First" }),
          makeResource({ id: "b", order: 2, monitorName: "Second" }),
        ],
      });

      renderPage();

      await waitForExplorer();

      expect(screen.getByText("Second")).toBeInTheDocument();

      const secondRow: HTMLElement = screen
        .queryAllByTestId("status-page-resource-row")
        .find((row: HTMLElement) => {
          return (row.textContent || "").includes("Second");
        })!;

      fireEvent.click(
        within(secondRow).getByTestId("status-page-resource-row-more"),
      );

      await flushEffects();

      fireEvent.click(screen.getByText("Move up"));

      await waitFor(() => {
        expect(mockMoveInList).toHaveBeenCalled();
      });

      const move: any = mockMoveInList.mock.calls[0]![0];

      expect(move.modelType).toBe(StatusPageResource);
      expect(move.id.toString()).toBe("b");
      expect(move.placeOfId.toString()).toBe("a");
      expect(mockUpdateById).not.toHaveBeenCalled();
    });

    test("removing a resource asks first, then deletes and reloads the group", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "a", monitorName: "Doomed" })],
      });

      renderPage();

      await waitForExplorer();

      expect(screen.getByText("Doomed")).toBeInTheDocument();

      const before: number = scopedResourceCalls(calls).length;

      fireEvent.click(screen.getByTestId("status-page-resource-row-more"));
      await flushEffects();

      fireEvent.click(screen.getByText("Remove from status page"));
      await flushEffects();

      expect(
        screen.getByText("Remove resource from status page"),
      ).toBeInTheDocument();

      fireEvent.click(screen.getByText("Remove"));

      await waitFor(() => {
        expect(mockDeleteItem).toHaveBeenCalled();
      });

      /* The group reloads itself rather than the page re-reading everything. */
      await waitFor(() => {
        expect(scopedResourceCalls(calls).length).toBe(before + 1);
      });
    });

    test("the add button opens the resource form for the selected group", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-add"));
      await flushEffects();

      expect(screen.getByTestId("model-form-modal").textContent).toBe(
        "Add a monitor to Market 1001",
      );
    });

    /*
     * The pane holds one group's worth of state - what is loading, which modal
     * is open, what a failed write said - and none of it means anything for the
     * next group.
     */
    test("a modal left open does not follow the operator to the next group", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      fireEvent.click(screen.getByTestId("status-page-resource-panel-add"));
      await flushEffects();

      expect(screen.getByTestId("model-form-modal")).toBeInTheDocument();

      await selectGroup("Market 1001");

      expect(screen.queryByTestId("model-form-modal")).not.toBeInTheDocument();
    });
  });

  describe("keeping the counts honest after a change", () => {
    test("a delete moves the group's badge without re-reading the status page", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({ id: "a", groupId: MARKET_ID, monitorName: "One" }),
          makeResource({ id: "b", groupId: MARKET_ID, monitorName: "Two" }),
        ],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      expect(
        within(navigatorRowByName("Market 1001")).getByTestId(
          "status-page-resource-navigator-count",
        ).textContent,
      ).toBe("2");

      const unscopedCallsBefore: number =
        resourceCalls(calls).length - scopedResourceCalls(calls).length;

      /* The next fetch of this group comes back with one fewer resource. */
      mockGetList.mockImplementation(async (callData: any): Promise<any> => {
        calls.push({
          modelType: callData.modelType,
          query: callData.query || {},
        });

        if (callData.modelType === StatusPageGroup) {
          return {
            data: buildHierarchy(),
            count: 4,
            skip: 0,
            limit: 4,
          };
        }

        return {
          data: [
            makeResource({
              id: "a",
              groupId: MARKET_ID,
              monitorName: "One",
            }),
          ],
          count: 1,
          skip: 0,
          limit: 1,
        };
      });

      fireEvent.click(
        screen
          .queryAllByTestId("status-page-resource-row-more")
          .slice(-1)[0] as HTMLElement,
      );
      await flushEffects();

      fireEvent.click(screen.getByText("Remove from status page"));
      await flushEffects();

      fireEvent.click(screen.getByText("Remove"));

      await waitFor(() => {
        expect(
          within(navigatorRowByName("Market 1001")).getByTestId(
            "status-page-resource-navigator-count",
          ).textContent,
        ).toBe("1");
      });

      /* Still exactly one unscoped pass over every resource: the one at load. */
      expect(
        resourceCalls(calls).length - scopedResourceCalls(calls).length,
      ).toBe(unscopedCallsBefore);
    });
  });

  /*
   * The half of this page that used to be Status Page > Groups. Every one of
   * these was previously reachable only by leaving the page you were working
   * on, doing the thing on another page, and coming back to it.
   */
  describe("changing the hierarchy without leaving the page", () => {
    test("a group is created from the page header, and the pane opens on it", async () => {
      const groups: Array<StatusPageGroup> = buildHierarchy();
      const calls: Array<GetListCall> = setUpApi({ groups: groups });

      renderPage();

      await waitForExplorer();

      const groupReadsBefore: number = groupCalls(calls).length;

      fireEvent.click(screen.getByText("New Group"));
      await flushEffects();

      expect(screen.getByTestId("model-form-modal").textContent).toBe(
        "Create New Status Page Group",
      );

      const created: StatusPageGroup = makeGroup({
        id: NEW_GROUP_ID,
        name: "Brand New",
        order: 6,
      });

      /*
       * The refetch has to come back holding it, or the pane would open on a
       * group the page does not know about.
       */
      groups.push(created);

      await act(async () => {
        await lastFormModal().onSuccess(created);
      });

      await waitForSettled();

      expect(screen.queryByTestId("model-form-modal")).not.toBeInTheDocument();
      expect(groupCalls(calls).length).toBe(groupReadsBefore + 1);

      /* The hierarchy on screen is the one that was re-read, not the old one. */
      expect(findNavigatorRow("Brand New")).toBeDefined();

      /*
       * A group is created in order to put monitors in it, so the next thing
       * the operator wants is already on screen.
       */
      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Brand New");
      expect(selectedGroupIds(calls).slice(-1)).toEqual([NEW_GROUP_ID]);
    });

    /*
     * The parent picker offers every group the API would accept, including ones
     * whose rows are not currently drawn - so a group can be created several
     * levels inside a collapsed branch. Opening only its immediate parent
     * leaves it exactly as invisible as opening nothing.
     */
    test("a group created inside a collapsed branch is revealed all the way down", async () => {
      const groups: Array<StatusPageGroup> = buildHierarchy();

      setUpApi({ groups: groups });

      renderPage();

      await waitForExplorer();

      /*
       * Closing the root takes its whole subtree off screen, so the group is
       * about to be created somewhere nobody can see.
       */
      fireEvent.click(
        within(navigatorRowByName("Corporate")).getByTestId(
          "status-page-resource-navigator-disclosure",
        ),
      );
      await flushEffects();

      expect(findNavigatorRow("Region 1000")).toBeUndefined();
      expect(findNavigatorRow("Market 1001")).toBeUndefined();

      fireEvent.click(screen.getByText("New Group"));
      await flushEffects();

      const nested: StatusPageGroup = makeGroup({
        id: NEW_GROUP_ID,
        name: "Deep Child",
        parentId: MARKET_ID,
        order: 9,
      });

      groups.push(nested);

      await act(async () => {
        await lastFormModal().onSuccess(nested);
      });

      await waitForSettled();

      expect(findNavigatorRow("Corporate")).toBeDefined();
      expect(findNavigatorRow("Region 1000")).toBeDefined();
      expect(findNavigatorRow("Market 1001")).toBeDefined();
      expect(findNavigatorRow("Deep Child")).toBeDefined();
    });

    /*
     * The parent is the group whose row was clicked. Without it pre-filled,
     * "add a sub group" is the create form with extra steps.
     */
    test("a sub group is created from the row of its parent, already nested", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      fireEvent.click(
        within(navigatorRowByName("Region 1000")).getByTestId(
          "status-page-resource-navigator-add-sub-group",
        ),
      );
      await flushEffects();

      expect(screen.getByTestId("model-form-modal")).toBeInTheDocument();
      expect(lastFormModal().initialValues).toEqual({
        parentStatusPageGroup: REGION_ID,
      });
    });

    test("a group is edited from its own row, in update mode", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      await openRowMenu("Market 1001");

      fireEvent.click(screen.getByText("Edit group"));
      await flushEffects();

      expect(screen.getByTestId("model-form-modal").textContent).toBe(
        "Edit Status Page Group",
      );
      expect(lastFormModal().modelIdToEdit.toString()).toBe(MARKET_ID);
    });

    /*
     * Re-reading the hierarchy after a group write must not blank the page: a
     * loader in place of the whole card would unmount the pane, which would
     * then re-read the selected group's resources for no reason at all.
     */
    test("re-reading the hierarchy leaves the pane where it was", async () => {
      const calls: Array<GetListCall> = setUpApi({
        groups: buildHierarchy(),
        resources: [
          makeResource({
            id: "market",
            groupId: MARKET_ID,
            monitorName: "Market Monitor",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      const scopedBefore: number = scopedResourceCalls(calls).length;

      await openRowMenu("Corporate");

      fireEvent.click(screen.getByText("Edit group"));
      await flushEffects();

      await act(async () => {
        await lastFormModal().onSuccess(
          makeGroup({ id: CORPORATE_ID, name: "Corporate", order: 1 }),
        );
      });

      await waitForSettled();

      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Market 1001");
      expect(screen.getByText("Market Monitor")).toBeInTheDocument();
      expect(scopedResourceCalls(calls).length).toBe(scopedBefore);
    });

    /*
     * `order` is one flat sequence across the whole status page and the service
     * renumbers everything between the two rows, so the write is "take the
     * place of the sibling above you" rather than an index.
     */
    /*
     * The group takes the neighbouring sibling's place, named by id
     * (ModelAPI.moveInList, #9611), however far apart their numbers are; the
     * server steps the groups between aside.
     */
    test("moving a group moves it to the neighbouring sibling's place", async () => {
      setUpApi({
        groups: [
          makeGroup({ id: CORPORATE_ID, name: "Corporate", order: 1 }),
          makeGroup({ id: GRID_ID, name: "Second", order: 7 }),
        ],
      });

      renderPage();

      await waitForExplorer();

      await openRowMenu("Second");

      fireEvent.click(screen.getByText("Move up"));

      await waitFor(() => {
        expect(mockMoveInList).toHaveBeenCalled();
      });

      const move: any = mockMoveInList.mock.calls[0]![0];

      expect(move.modelType).toBe(StatusPageGroup);
      expect(move.id.toString()).toBe(GRID_ID);
      expect(move.placeOfId.toString()).toBe(CORPORATE_ID);
      expect(mockUpdateById).not.toHaveBeenCalled();
    });

    /*
     * Deleting a group takes its sub groups, the resources in them, and any
     * monitor rules pointing at them. Nothing on the row says so, so the
     * confirmation has to - and a pane still aimed at the deleted branch would
     * sit there fetching something that no longer exists.
     */
    test("deleting the selected group says what goes with it, then moves the pane out", async () => {
      const groups: Array<StatusPageGroup> = buildHierarchy();

      setUpApi({
        groups: groups,
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Region 1000");

      await openRowMenu("Region 1000");

      fireEvent.click(screen.getByText("Delete group"));
      await flushEffects();

      const confirmation: string =
        screen.getByTestId("confirm-modal-description").textContent || "";

      expect(confirmation).toContain("1 group nested inside it");
      expect(confirmation).toContain("monitor rules");
      expect(confirmation).toContain("This cannot be undone.");

      /* What the refetch will return: the branch is gone. */
      groups.splice(
        0,
        groups.length,
        makeGroup({ id: CORPORATE_ID, name: "Corporate", order: 1 }),
      );

      fireEvent.click(screen.getByText("Delete"));

      await waitFor(() => {
        expect(mockDeleteItem).toHaveBeenCalled();
      });

      await waitForSettled();

      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Top of page");

      /* And the branch really is gone from the tree, not just from the pane. */
      expect(findNavigatorRow("Region 1000")).toBeUndefined();
      expect(findNavigatorRow("Market 1001")).toBeUndefined();
    });

    /*
     * The cascade moves numbers nobody counted - every resource in the deleted
     * group and in every group under it - so this is the one write on the page
     * where the badges have to be read again rather than adjusted.
     */
    test("a group delete re-reads the counts it could not have worked out", async () => {
      const groups: Array<StatusPageGroup> = buildHierarchy();
      const calls: Array<GetListCall> = setUpApi({
        groups: groups,
        resources: [
          makeResource({
            id: "market",
            groupId: MARKET_ID,
            monitorName: "Market Monitor",
          }),
        ],
      });

      renderPage();

      await waitForExplorer();

      const unscopedBefore: number =
        resourceCalls(calls).length - scopedResourceCalls(calls).length;

      await openRowMenu("Market 1001");

      fireEvent.click(screen.getByText("Delete group"));
      await flushEffects();

      fireEvent.click(screen.getByText("Delete"));

      await waitFor(() => {
        expect(mockDeleteItem).toHaveBeenCalled();
      });

      await waitForSettled();

      expect(
        resourceCalls(calls).length - scopedResourceCalls(calls).length,
      ).toBe(unscopedBefore + 1);
    });

    /*
     * The pane names exactly one group, and on a touch screen it is the only
     * place a group can be acted on - there is no hover to reveal a row's
     * cluster.
     */
    test("the pane offers the selected group's own actions too", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-more"));
      await flushEffects();

      const labels: Array<string> = within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((item: HTMLElement) => {
          return item.textContent || "";
        });

      /*
       * Everything the tree's hover-revealed row cluster offers, because a
       * touch screen has no hover and this menu is the only way in.
       */
      expect(labels).toEqual([
        "Add multiple monitors",
        "Edit this group",
        "Add a sub group",
        "Move group up",
        "Move group down",
        "Show group ID",
        "Refresh",
        "Delete this group",
      ]);
    });

    /*
     * Offered but disabled rather than absent: a menu whose contents change
     * shape from group to group is a menu you have to read every time.
     */
    test("a move with no sibling that way is offered but disabled", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      await selectGroup("Region 1000");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-more"));
      await flushEffects();

      const menu: HTMLElement = screen.getByRole("menu");

      /* The only group at its level, so neither direction is available. */
      expect(
        within(menu).getByText("Move group up").closest("button"),
      ).toBeDisabled();
      expect(
        within(menu).getByText("Move group down").closest("button"),
      ).toBeDisabled();
    });

    /*
     * The ungrouped bucket is a real place on a status page but it is not a
     * group, so nothing that acts on a group is offered while it is selected.
     */
    test("the ungrouped bucket is not offered group actions", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      expect(
        screen.getByTestId("status-page-resource-panel-title").textContent,
      ).toBe("Top of page");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-more"));
      await flushEffects();

      const labels: Array<string> = within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((item: HTMLElement) => {
          return item.textContent || "";
        });

      expect(labels).toEqual([
        "Add multiple monitors",
        "Create a group",
        "Refresh",
      ]);
    });

    /*
     * The pane is the whole group-management surface on a touch screen, so its
     * menu has to be gated exactly as the tree's row actions are. Everything
     * here would otherwise be an action that can only ever fail at the API.
     */
    test("a viewer who may not change the hierarchy is offered none of it", async () => {
      mockIsMasterAdmin.mockReturnValue(false);

      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      /* The hierarchy is still there to get around in, and still selectable. */
      expect(navigatorRows().length).toBeGreaterThan(0);
      expect(
        screen.queryAllByTestId("status-page-resource-navigator-add-sub-group")
          .length,
      ).toBe(0);

      await openRowMenu("Market 1001");

      /* Reading an id is not a write, so it survives; nothing else does. */
      expect(
        within(screen.getByRole("menu"))
          .getAllByRole("menuitem")
          .map((item: HTMLElement) => {
            return item.textContent || "";
          }),
      ).toEqual(["Show ID"]);

      fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
      await flushEffects();

      fireEvent.click(screen.getByTestId("status-page-resource-panel-more"));
      await flushEffects();

      const labels: Array<string> = within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((item: HTMLElement) => {
          return item.textContent || "";
        });

      expect(labels).toEqual(["Show group ID", "Refresh"]);
    });
  });

  /*
   * The settings that change what a visitor sees. They live three steps into
   * the group form, and the old Groups page badged them on every row; the pane
   * header is the only place they surface now, so this is the only thing
   * standing between an operator and a group that is quietly published
   * collapsed.
   */
  describe("what the pane says about the group itself", () => {
    const GROUP_WITH_SETTINGS: string = "0198c8ec-2a1d-7f0c-9e75-384194163020";
    const PLAIN_GROUP: string = "0198c8ec-2a1d-7f0c-9e75-384194163021";

    type SetUpSettingsFunction = () => void;

    const setUpSettings: SetUpSettingsFunction = (): void => {
      setUpApi({
        groups: [
          makeGroup({
            id: GROUP_WITH_SETTINGS,
            name: "Published Quietly",
            order: 1,
            description: "Only the on-call team looks at this one.",
            isExpandedByDefault: false,
            showUptimePercent: true,
          }),
          makeGroup({ id: PLAIN_GROUP, name: "Plain", order: 2 }),
        ],
      });
    };

    test("a group that is published collapsed, with uptime, and has a description says all three", async () => {
      setUpSettings();

      renderPage();

      await waitForExplorer();

      await selectGroup("Published Quietly");

      expect(
        screen.getByTestId("status-page-resource-panel-collapsed-by-default"),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId("status-page-resource-panel-uptime"),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId("status-page-resource-panel-description")
          .textContent,
      ).toBe("Only the on-call team looks at this one.");
    });

    test("a group with none of them says none of them", async () => {
      setUpSettings();

      renderPage();

      await waitForExplorer();

      await selectGroup("Plain");

      expect(
        screen.queryByTestId("status-page-resource-panel-collapsed-by-default"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByTestId("status-page-resource-panel-uptime"),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByTestId("status-page-resource-panel-description"),
      ).not.toBeInTheDocument();
    });

    /*
     * A grid group with no axes has nowhere to put a resource - the public page
     * drops anything whose axis values are not among the group's own - so the
     * add button is withdrawn. On its own that reads as a broken screen, so the
     * pane has to say why and hand over the control that fixes it.
     */
    test("a grid group with no axes explains itself and offers the way out", async () => {
      const grid: StatusPageGroup = makeGroup({
        id: GRID_ID,
        name: "Matrix",
        order: 1,
        viewMode: StatusPageGroupViewMode.Grid,
      });

      setUpApi({ groups: [grid] });

      renderPage();

      await waitForExplorer();

      await selectGroup("Matrix");

      expect(
        screen.getByTestId("status-page-resource-panel-grid-setup").textContent,
      ).toContain("no rows or columns");
      expect(
        screen.queryByTestId("status-page-resource-panel-add"),
      ).not.toBeInTheDocument();

      fireEvent.click(
        screen.getByTestId("status-page-resource-panel-grid-setup-edit"),
      );
      await flushEffects();

      expect(screen.getByTestId("model-form-modal").textContent).toBe(
        "Edit Status Page Group",
      );
    });
  });

  /*
   * Clearing a group, in one decision rather than twenty seven.
   *
   * The reporter had a group holding twenty seven monitors and no way to say so:
   * every removal was its own overflow menu, its own confirmation and its own
   * reload of the group underneath them (issue #3419). The list carries a box
   * per row and a box at the top of it now, and the bulk bar turns whatever is
   * ticked into one confirmation and one pass of deletes.
   *
   * What is worth pinning down is not that a checkbox renders. It is that the
   * selection means what it says: that "select all" under a search means the
   * search's matches, that a selection cannot outlive the group it was made in
   * or the rows it was made of, and that a removal which fails halfway says
   * which of them did not go.
   */
  describe("removing several resources at once", () => {
    type ResourceRowsFunction = () => Array<HTMLElement>;

    const resourceRows: ResourceRowsFunction = (): Array<HTMLElement> => {
      return screen.queryAllByTestId("status-page-resource-row");
    };

    type ResourceRowByNameFunction = (name: string) => HTMLElement;

    const resourceRowByName: ResourceRowByNameFunction = (
      name: string,
    ): HTMLElement => {
      const row: HTMLElement | undefined = resourceRows().find(
        (candidate: HTMLElement) => {
          return (candidate.textContent || "").includes(name);
        },
      );

      if (!row) {
        throw new Error(`No resource row called ${name} is on screen`);
      }

      return row;
    };

    type SelectResourceFunction = (name: string) => Promise<void>;

    const selectResource: SelectResourceFunction = async (
      name: string,
    ): Promise<void> => {
      fireEvent.click(within(resourceRowByName(name)).getByRole("checkbox"));

      await flushEffects();
    };

    type SelectAllResourcesFunction = () => Promise<void>;

    const selectAllResources: SelectAllResourcesFunction =
      async (): Promise<void> => {
        fireEvent.click(
          screen.getByTestId("status-page-resource-list-select-all"),
        );

        await flushEffects();
      };

    type BulkBarFunction = () => HTMLElement | null;

    const bulkBar: BulkBarFunction = (): HTMLElement | null => {
      return screen.queryByTestId("status-page-resource-panel-bulk-actions");
    };

    type OpenBulkMenuFunction = () => Promise<void>;

    const openBulkMenu: OpenBulkMenuFunction = async (): Promise<void> => {
      fireEvent.click(screen.getByText("Bulk Actions"));

      await flushEffects();
    };

    /* Through the menu, the confirmation, and out the other side. */
    type ConfirmBulkRemoveFunction = () => Promise<void>;

    const confirmBulkRemove: ConfirmBulkRemoveFunction =
      async (): Promise<void> => {
        await openBulkMenu();

        fireEvent.click(screen.getByText("Remove from status page"));
        await flushEffects();

        fireEvent.click(screen.getByText("Remove from status page"));
        await flushEffects();
      };

    type DeletedIdsFunction = () => Array<string>;

    const deletedIds: DeletedIdsFunction = (): Array<string> => {
      return mockDeleteItem.mock.calls.map((call: Array<any>) => {
        return call[0].id.toString();
      });
    };

    type SetUpGroupFunction = (
      resources?: Array<StatusPageResource> | undefined,
    ) => Array<GetListCall>;

    const setUpGroup: SetUpGroupFunction = (
      resources?: Array<StatusPageResource> | undefined,
    ): Array<GetListCall> => {
      return setUpApi({
        groups: buildHierarchy(),
        resources: resources || [
          makeResource({ id: "a", monitorName: "API", order: 1 }),
          makeResource({ id: "b", monitorName: "Database", order: 2 }),
          makeResource({ id: "c", monitorName: "Cache", order: 3 }),
        ],
      });
    };

    describe("making a selection", () => {
      test("every row has a box, and the list is topped by one", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        expect(
          screen.queryAllByTestId("status-page-resource-row-select").length,
        ).toBe(3);
        expect(
          screen.getByTestId("status-page-resource-list-select-all"),
        ).toBeInTheDocument();
      });

      test("nothing is offered until something is ticked", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        expect(bulkBar()).not.toBeInTheDocument();

        await selectResource("Database");

        expect(bulkBar()).toBeInTheDocument();
      });

      test("the bar counts what is ticked, in the singular when there is one", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectResource("Database");

        expect(bulkBar()!.textContent).toContain("1 resource Selected");

        await selectResource("Cache");

        expect(bulkBar()!.textContent).toContain("2 resources Selected");
      });

      test("un-ticking the last row puts the bar away again", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectResource("Database");
        await selectResource("Database");

        expect(bulkBar()).not.toBeInTheDocument();
      });

      test("the box at the top selects the whole group, and clears it again", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectAllResources();

        expect(bulkBar()!.textContent).toContain("3 resources Selected");

        resourceRows().forEach((row: HTMLElement) => {
          expect(row).toHaveAttribute("data-selected", "true");
        });

        await selectAllResources();

        expect(bulkBar()).not.toBeInTheDocument();
      });

      /*
       * Half filled rather than empty. A box that can never reach "all
       * selected" and sits permanently empty reads as a selection that was
       * lost.
       */
      test("the box at the top is half filled while only some rows are", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectResource("API");

        const selectAll: HTMLInputElement = screen.getByTestId(
          "status-page-resource-list-select-all",
        ) as HTMLInputElement;

        expect(selectAll.checked).toBe(false);
        expect(selectAll.indeterminate).toBe(true);

        await selectResource("Database");
        await selectResource("Cache");

        expect(
          (
            screen.getByTestId(
              "status-page-resource-list-select-all",
            ) as HTMLInputElement
          ).checked,
        ).toBe(true);
      });

      /*
       * The search is the whole reason a "select all" is worth having on a
       * group of twenty seven: pick out the ones that share a name, then clear
       * them. So it has to mean the matches and nothing else.
       */
      test("select all under a search takes the matches and leaves the rest", async () => {
        setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "a", monitorName: "Prod API" }),
            makeResource({ id: "b", monitorName: "Prod Database" }),
            makeResource({ id: "c", monitorName: "Staging Cache" }),
          ],
        });

        renderPage();

        await waitForExplorer();

        fireEvent.change(
          screen.getByTestId("status-page-resource-panel-search"),
          { target: { value: "prod" } },
        );
        await flushEffects();

        expect(resourceRows().length).toBe(2);

        await selectAllResources();

        expect(bulkBar()!.textContent).toContain("2 resources Selected");
      });

      /*
       * And a selection made before the search is still a selection: the rows
       * the filter hid are not rows the operator changed their mind about.
       */
      test("a selection survives a search being typed and cleared", async () => {
        setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "a", monitorName: "Prod API" }),
            makeResource({ id: "b", monitorName: "Staging Cache" }),
          ],
        });

        renderPage();

        await waitForExplorer();

        await selectResource("Staging Cache");

        fireEvent.change(
          screen.getByTestId("status-page-resource-panel-search"),
          { target: { value: "prod" } },
        );
        await flushEffects();

        /* Off screen, still counted. */
        expect(resourceRows().length).toBe(1);
        expect(bulkBar()!.textContent).toContain("1 resource Selected");

        fireEvent.change(
          screen.getByTestId("status-page-resource-panel-search"),
          { target: { value: "" } },
        );
        await flushEffects();

        expect(resourceRowByName("Staging Cache")).toHaveAttribute(
          "data-selected",
          "true",
        );
      });

      /*
       * A selection belongs to the group it was made in. Carrying it across
       * would aim a removal at rows the operator is no longer looking at.
       */
      test("a selection does not follow the operator to the next group", async () => {
        setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "loose", monitorName: "Loose" }),
            makeResource({
              id: "market",
              groupId: MARKET_ID,
              monitorName: "Market Monitor",
            }),
          ],
        });

        renderPage();

        await waitForExplorer();

        await selectResource("Loose");

        expect(bulkBar()).toBeInTheDocument();

        await selectGroup("Market 1001");

        expect(bulkBar()).not.toBeInTheDocument();
      });

      /*
       * Ticking rows is only worth offering to somebody who can act on them,
       * and removing is the only thing this pane does with a selection.
       */
      test("a viewer who may not remove anything is offered no boxes", async () => {
        mockIsMasterAdmin.mockReturnValue(false);

        setUpGroup();

        renderPage();

        await waitForExplorer();

        expect(resourceRows().length).toBe(3);
        expect(
          screen.queryAllByTestId("status-page-resource-row-select").length,
        ).toBe(0);
        expect(
          screen.queryByTestId("status-page-resource-list-select-all"),
        ).not.toBeInTheDocument();
      });
    });

    describe("removing what was selected", () => {
      test("asks once, naming the number, and says the monitors survive", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectResource("API");
        await selectResource("Cache");

        await openBulkMenu();

        fireEvent.click(screen.getByText("Remove from status page"));
        await flushEffects();

        expect(screen.getByText("Remove 2 resources")).toBeInTheDocument();
        expect(
          screen.getByText(
            "Are you sure you want to remove 2 resources from this status page? The monitors themselves are not deleted.",
          ),
        ).toBeInTheDocument();

        /* Nothing has been written yet - the question is still on screen. */
        expect(mockDeleteItem).not.toHaveBeenCalled();
      });

      test("deletes exactly the rows that were ticked, and no others", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectResource("API");
        await selectResource("Cache");

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(2);
        });

        expect(deletedIds().sort()).toEqual(["a", "c"]);
      });

      test("clears a whole group from one press of the box at the top", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectAllResources();

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(3);
        });

        expect(deletedIds().sort()).toEqual(["a", "b", "c"]);
      });

      /*
       * The report of what happened is the last thing on screen, and clearing
       * the selection is what takes it away - so the group is only re-read once
       * the operator has dismissed it.
       */
      test("re-reads the group and drops the selection once the report is closed", async () => {
        const calls: Array<GetListCall> = setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectResource("API");

        const before: number = scopedResourceCalls(calls).length;

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(1);
        });

        /* Still on screen, still reporting, and the group not yet re-read. */
        expect(scopedResourceCalls(calls).length).toBe(before);
        expect(screen.getByText("Completed")).toBeInTheDocument();

        fireEvent.click(screen.getByText("Close"));

        await waitFor(() => {
          expect(scopedResourceCalls(calls).length).toBe(before + 1);
        });

        await waitForSettled();

        expect(bulkBar()).not.toBeInTheDocument();
      });

      test("moves the group's count badge without re-reading the status page", async () => {
        const calls: Array<GetListCall> = setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "a", groupId: MARKET_ID, monitorName: "One" }),
            makeResource({ id: "b", groupId: MARKET_ID, monitorName: "Two" }),
            makeResource({
              id: "c",
              groupId: MARKET_ID,
              monitorName: "Three",
            }),
          ],
        });

        renderPage();

        await waitForExplorer();

        await selectGroup("Market 1001");

        expect(
          within(navigatorRowByName("Market 1001")).getByTestId(
            "status-page-resource-navigator-count",
          ).textContent,
        ).toBe("3");

        const unscopedCallsBefore: number =
          resourceCalls(calls).length - scopedResourceCalls(calls).length;

        await selectResource("One");
        await selectResource("Two");

        /* Whatever is asked for next, the group now holds one resource. */
        mockGetList.mockImplementation(async (callData: any): Promise<any> => {
          calls.push({
            modelType: callData.modelType,
            query: callData.query || {},
          });

          if (callData.modelType === StatusPageGroup) {
            return {
              data: buildHierarchy(),
              count: 4,
              skip: 0,
              limit: 4,
            };
          }

          return {
            data: [
              makeResource({
                id: "c",
                groupId: MARKET_ID,
                monitorName: "Three",
              }),
            ],
            count: 1,
            skip: 0,
            limit: 1,
          };
        });

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(2);
        });

        fireEvent.click(screen.getByText("Close"));

        await waitFor(() => {
          expect(
            within(navigatorRowByName("Market 1001")).getByTestId(
              "status-page-resource-navigator-count",
            ).textContent,
          ).toBe("1");
        });

        expect(
          resourceCalls(calls).length - scopedResourceCalls(calls).length,
        ).toBe(unscopedCallsBefore);
      });

      /*
       * There is no bulk delete endpoint, so a removal is a pass of single
       * deletes and any one of them can fail. The ones that went stay gone, and
       * the operator is told which did not - by name, because "1 failed" over
       * twenty seven rows is not something anybody can act on.
       */
      test("reports the ones that failed by name, and keeps the ones that went", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        mockDeleteItem.mockImplementation(async (data: any): Promise<any> => {
          if (data.id.toString() === "b") {
            throw new Error("Database is not yours to remove");
          }

          return {};
        });

        await selectAllResources();

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(3);
        });

        expect(screen.getByText("Completed")).toBeInTheDocument();
        expect(screen.getByText("2 resources succeeded")).toBeInTheDocument();
        expect(screen.getByText("1 resource failed")).toBeInTheDocument();

        /*
         * Scoped to the failure the report drew, not to the page: the row it
         * names is still in the list behind the modal, because a removal that
         * failed removed nothing. The name and the reason are each isolated
         * (d274736eda), so the failure is their group in the failed list.
         */
        const failure: HTMLElement | null = screen
          .getByText("Database is not yours to remove")
          .closest('[data-testid="bulk-action-failed-items-group"]');

        expect(failure).not.toBeNull();
        expect(within(failure!).getByText("Database")).toBeInTheDocument();

        expect(resourceRowByName("Database")).toBeInTheDocument();
      });

      test("a removal that fails outright still names what it was", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        mockDeleteItem.mockImplementation(async (): Promise<any> => {
          throw new Error("Status page is read only");
        });

        await selectResource("API");

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(1);
        });

        expect(screen.getByText("1 resource failed")).toBeInTheDocument();
        expect(
          screen.getByText("Status page is read only"),
        ).toBeInTheDocument();
      });

      /*
       * The bar's own "Select all" is the whole group rather than the filtered
       * view - which is how it differs from the box at the top of the list, and
       * why it is offered at all once a search is on.
       */
      test("the bar offers the rest of the group when the list is filtered", async () => {
        setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "a", monitorName: "Prod API" }),
            makeResource({ id: "b", monitorName: "Staging Cache" }),
          ],
        });

        renderPage();

        await waitForExplorer();

        fireEvent.change(
          screen.getByTestId("status-page-resource-panel-search"),
          { target: { value: "prod" } },
        );
        await flushEffects();

        await selectAllResources();

        expect(bulkBar()!.textContent).toContain("1 resource Selected");

        fireEvent.click(screen.getByText("Select All resources"));
        await flushEffects();

        expect(bulkBar()!.textContent).toContain("2 resources Selected");
      });

      /*
       * A group past the request's row cap holds resources this pane never
       * loaded, so "everything" is everything that arrived. Saying so is the
       * difference between a cleared group and a group that looks cleared:
       * the bar's count says how many of how many ("1 of 4,000 selected"),
       * as every table's does since #6025, where a note under it said it in
       * three sentences.
       */
      test("says so when the group holds more than the pane could load", async () => {
        setUpApi({ groups: buildHierarchy() });

        /*
         * One row back, four thousand claimed. That is what a group past the
         * request's row cap looks like from here.
         */
        mockGetList.mockImplementation(async (callData: any): Promise<any> => {
          if (callData.modelType === StatusPageGroup) {
            return {
              data: buildHierarchy(),
              count: 4,
              skip: 0,
              limit: 4,
            };
          }

          return {
            data: [makeResource({ id: "a", monitorName: "API" })],
            count: 4000,
            skip: 0,
            limit: 1,
          };
        });

        renderPage();

        await waitForExplorer();

        await selectAllResources();

        expect(bulkBar()!.textContent).toContain(
          `1 of ${(4000).toLocaleString()} selected`,
        );
        expect(bulkBar()!.textContent).not.toContain("matching resources");
        expect(bulkBar()!.textContent).not.toContain("You can only select");
      });

      test("the whole bar goes away when the selection is cleared by hand", async () => {
        setUpGroup();

        renderPage();

        await waitForExplorer();

        await selectAllResources();

        fireEvent.click(screen.getByText("Clear Selection"));
        await flushEffects();

        expect(bulkBar()).not.toBeInTheDocument();
        resourceRows().forEach((row: HTMLElement) => {
          expect(row).toHaveAttribute("data-selected", "false");
        });
      });
    });

    /*
     * A grid group is the same resources arranged differently, and clearing
     * twenty seven of them one at a time is no better there.
     */
    describe("a grid group", () => {
      test("selects from its chips and removes them the same way", async () => {
        setUpApi({
          groups: buildHierarchy(),
          resources: [
            makeResource({ id: "loose", monitorName: "Loose" }),
            makeResource({
              id: "grid-a",
              groupId: GRID_ID,
              monitorName: "Auth US",
              rowAxisValue: "Auth",
              columnAxisValue: "US-East",
            }),
            makeResource({
              id: "grid-b",
              groupId: GRID_ID,
              monitorName: "API EU",
              rowAxisValue: "API",
              columnAxisValue: "EU-West",
            }),
          ],
        });

        renderPage();

        await waitForExplorer();

        await selectGroup("Grid Group");

        expect(
          screen.getByTestId("status-page-resource-grid"),
        ).toBeInTheDocument();

        fireEvent.click(screen.getByLabelText("Select Auth US"));
        await flushEffects();
        fireEvent.click(screen.getByLabelText("Select API EU"));
        await flushEffects();

        expect(bulkBar()!.textContent).toContain("2 resources Selected");

        await confirmBulkRemove();

        await waitFor(() => {
          expect(mockDeleteItem).toHaveBeenCalledTimes(2);
        });

        expect(deletedIds().sort()).toEqual(["grid-a", "grid-b"]);
      });
    });
  });

  /*
   * "The idea is to make software as simple as possible to use and reduce
   * decision paralysis." The forms this page opens ask for what a resource
   * or a group cannot exist without, and fold the rest: none of them walks
   * steps any more. Read off the props the page hands each dialog.
   */
  describe("the forms it opens", () => {
    type FieldKeysFunction = (fields: Array<any>) => Array<string>;

    const fieldKeys: FieldKeysFunction = (
      fields: Array<any>,
    ): Array<string> => {
      return fields.map((field: any): string => {
        return Object.keys(field.field || {})[0] || "";
      });
    };

    const RESOURCE_FIELD_KEYS: Array<string> = [
      "monitor",
      "displayName",
      "displayDescription",
      "displayTooltip",
      "showCurrentStatus",
      "showUptimePercent",
      "uptimePercentPrecision",
      "showStatusHistoryChart",
    ];

    test("Add Monitor is one page: the monitor, its name, then Advanced", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Market 1001");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-add"));
      await flushEffects();

      const formProps: any = lastFormModal().formProps;

      expect(formProps.steps).toBeUndefined();
      expect(fieldKeys(formProps.fields)).toEqual(RESOURCE_FIELD_KEYS);

      expect(formProps.fields[0].collapsibleSection).toBeUndefined();
      expect(formProps.fields[1].collapsibleSection).toBeUndefined();

      const advanced: any = formProps.fields[2].collapsibleSection;

      expect(advanced.id).toBe("advanced");
      expect(advanced.title).toBe("More fields");

      for (const field of formProps.fields.slice(2)) {
        expect(field.collapsibleSection).toBe(advanced);
      }

      for (const field of formProps.fields) {
        expect(field.stepId).toBeUndefined();
      }
    });

    /*
     * Every resource in a grid group lives in a cell. The row and column are
     * what the group needs from it, so they are asked for under the name,
     * never folded away under Advanced.
     */
    test("a grid group's Add Monitor asks for the cell above the fold", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      await selectGroup("Grid Group");

      fireEvent.click(screen.getByTestId("status-page-resource-panel-add"));
      await flushEffects();

      const fields: Array<any> = lastFormModal().formProps.fields;

      expect(fieldKeys(fields)).toEqual([
        "monitor",
        "displayName",
        "rowAxisValue",
        "columnAxisValue",
        ...RESOURCE_FIELD_KEYS.slice(2),
      ]);

      const [row, column]: Array<any> = fields.slice(2, 4);

      expect(row.title).toBe("Service (Row)");
      expect(column.title).toBe("Region (Column)");

      for (const cellField of [row, column]) {
        expect(cellField.required).toBe(true);
        expect(cellField.collapsibleSection).toBeUndefined();
        expect(cellField.stepId).toBeUndefined();
      }

      expect(row.dropdownOptions).toEqual([
        { label: "Auth", value: "Auth" },
        { label: "API", value: "API" },
      ]);
    });

    test("Edit resource is the same one-page form", async () => {
      setUpApi({
        groups: buildHierarchy(),
        resources: [makeResource({ id: "loose", monitorName: "Loose" })],
      });

      renderPage();

      await waitForExplorer();

      fireEvent.click(screen.getByRole("button", { name: "Edit Loose" }));
      await flushEffects();

      expect(screen.getByTestId("model-form-modal").textContent).toBe(
        "Edit resource",
      );

      const formProps: any = lastFormModal().formProps;

      expect(formProps.steps).toBeUndefined();
      expect(fieldKeys(formProps.fields)).toEqual(RESOURCE_FIELD_KEYS);
    });

    test("the group form is one page: its name and parent, then Layout and Advanced folded", async () => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      fireEvent.click(screen.getByText("New Group"));
      await flushEffects();

      const formProps: any = lastFormModal().formProps;

      expect(formProps.steps).toBeUndefined();
      expect(fieldKeys(formProps.fields)).toEqual([
        "name",
        "parentStatusPageGroup",
        "viewMode",
        "rowAxisLabel",
        "rowAxisValues",
        "columnAxisLabel",
        "columnAxisValues",
        "description",
        "isExpandedByDefault",
        "showCurrentStatus",
        "statusAggregation",
        "offlineThresholdPercent",
        "showUptimePercent",
        "uptimePercentPrecision",
      ]);

      const layout: any = formProps.fields[2].collapsibleSection;
      const advanced: any = formProps.fields[7].collapsibleSection;

      expect(formProps.fields[0].collapsibleSection).toBeUndefined();
      expect(formProps.fields[1].collapsibleSection).toBeUndefined();

      for (const field of formProps.fields.slice(2, 7)) {
        expect(field.collapsibleSection).toBe(layout);
      }

      for (const field of formProps.fields.slice(7)) {
        expect(field.collapsibleSection).toBe(advanced);
      }

      expect(layout.title).toBe("Layout");
      expect(advanced.title).toBe("More fields");
      // Advanced stays folded on Edit; Layout opens for a grid.
      expect(advanced.openWhenConfigured).toBe(false);
      expect(layout.openWhenConfigured).not.toBe(false);

      // Folded, Layout says what the group is laid out as.
      expect(layout.getSummary({})).toEqual(["List"]);
      expect(
        layout.getSummary({ viewMode: StatusPageGroupViewMode.List }),
      ).toEqual(["List"]);
      expect(
        layout.getSummary({ viewMode: StatusPageGroupViewMode.Grid }),
      ).toEqual(["Grid"]);
      expect(
        layout.isConfigured({ viewMode: StatusPageGroupViewMode.Grid }),
      ).toBe(true);
      expect(
        layout.isConfigured({ viewMode: StatusPageGroupViewMode.List }),
      ).toBe(false);
    });

    /*
     * The fields drawn by the real form: a list group's Layout is one folded
     * line saying "List"; a grid group's opens by itself onto the axes it
     * needs - which is where "Set up the grid" lands.
     */
    test.each([
      [
        "a list group's Layout is folded and says List",
        {
          name: "Corporate",
          viewMode: StatusPageGroupViewMode.List,
        },
        false,
      ],
      [
        "a grid group's Layout opens by itself onto its axes",
        {
          name: "Grid Group",
          viewMode: StatusPageGroupViewMode.Grid,
          rowAxisLabel: "Service",
          columnAxisLabel: "Region",
        },
        true,
      ],
    ])("%s", async (_title: string, values: any, isOpen: boolean) => {
      setUpApi({ groups: buildHierarchy() });

      renderPage();

      await waitForExplorer();

      fireEvent.click(screen.getByText("New Group"));
      await flushEffects();

      const fields: Array<any> = lastFormModal().formProps.fields;

      const view: ReturnType<typeof render> = render(
        <BasicForm
          id="status-page-group-form-under-test"
          name="Status Page Group"
          fields={fields}
          initialValues={values}
          onSubmit={() => {
            // Not submitted.
          }}
          submitButtonText="Save Changes"
        />,
      );

      const form: HTMLElement = view.container;

      const layoutHeader: HTMLElement = await within(form).findByRole(
        "button",
        { name: "Layout" },
      );
      const advancedHeader: HTMLElement = within(form).getByRole("button", {
        name: "More fields",
      });

      // More fields always starts folded, naming what it holds.
      expect(advancedHeader).toHaveAttribute("aria-expanded", "false");
      expect(listedNames(advancedHeader)).toContain("Group Description");
      expect(
        getByTextOutsideFoldedHeaders(form, "Group Description"),
      ).not.toBeVisible();

      expect(layoutHeader).toHaveAttribute(
        "aria-expanded",
        isOpen ? "true" : "false",
      );

      if (isOpen) {
        expect(within(form).getByText("View Mode")).toBeVisible();
        expect(within(form).getByText("Row Axis Label")).toBeVisible();
        expect(within(form).getByText("Column Axis Values")).toBeVisible();
      } else {
        expect(within(form).getByText("View Mode")).not.toBeVisible();
        expect(
          within(form).getByTestId("collapsible-section-summary"),
        ).toHaveTextContent("List");
      }

      // The name and parent are always on the page.
      expect(within(form).getByText("Group Name")).toBeVisible();
      expect(within(form).getByText("Parent Group")).toBeVisible();
    });

    /*
     * An existing group opened for editing: its Advanced section says
     * "Configured" only when something in it is off its default. A group
     * left expanded, with its status shown and no uptime, is at its defaults
     * - the column defaults isExpandedByDefault to on, and the form must
     * know that on Edit too, or every ordinary group would say "Configured".
     */
    test.each([
      [
        "a group at its defaults says nothing",
        {
          isExpandedByDefault: true,
          showCurrentStatus: true,
          showUptimePercent: false,
        },
        false,
      ],
      [
        "a group published collapsed says Configured",
        {
          isExpandedByDefault: false,
          showCurrentStatus: true,
          showUptimePercent: false,
        },
        true,
      ],
      [
        "a group with uptime shown says Configured",
        {
          isExpandedByDefault: true,
          showCurrentStatus: true,
          showUptimePercent: true,
          uptimePercentPrecision: UptimePrecision.ONE_DECIMAL,
        },
        true,
      ],
      [
        "a group with a description says Configured",
        {
          isExpandedByDefault: true,
          showCurrentStatus: true,
          showUptimePercent: false,
          description: "Everything behind the checkout.",
        },
        true,
      ],
    ])(
      "Edit: %s on the folded Advanced header",
      async (_title: string, settings: any, isConfigured: boolean) => {
        setUpApi({ groups: buildHierarchy() });

        renderPage();

        await waitForExplorer();

        fireEvent.click(screen.getByText("New Group"));
        await flushEffects();

        const fields: Array<any> = lastFormModal().formProps.fields;

        const expandField: any = fields.find((field: any): boolean => {
          return Boolean(field.field?.isExpandedByDefault);
        });

        // The column's default, written on the field itself.
        expect(expandField.defaultValue).toBe(true);

        const view: ReturnType<typeof render> = render(
          <BasicForm
            id="status-page-group-edit-under-test"
            name="Status Page Group"
            fields={fields}
            initialValues={{
              name: "Corporate",
              viewMode: StatusPageGroupViewMode.List,
              ...settings,
            }}
            onSubmit={() => {
              // Not submitted.
            }}
            submitButtonText="Save Changes"
          />,
        );

        const form: HTMLElement = view.container;

        const advancedHeader: HTMLElement = await within(form).findByRole(
          "button",
          { name: "More fields" },
        );

        // Folded either way: Edit never opens Advanced by itself.
        expect(advancedHeader).toHaveAttribute("aria-expanded", "false");

        if (isConfigured) {
          expect(hasSetChip(advancedHeader)).toBe(true);
        } else {
          expect(setChips(advancedHeader)).toEqual([]);
        }
      },
    );
  });
});
