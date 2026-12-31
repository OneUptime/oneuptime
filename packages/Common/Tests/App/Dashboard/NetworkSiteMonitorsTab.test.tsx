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
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE MONITORS TAB OF A NETWORK SITE (#22009).
 *
 * A shop is more than its router: its server, its till and its website have
 * monitors of their own, and their status counts toward the shop's health.
 * The tab is the Monitors list of this site alone. From it a monitor is
 * created at the site, one that exists is put there, and one is taken away -
 * moved, never deleted. Whoever may not edit monitors sees the list and no
 * way to change it.
 *
 * The list itself (MonitorTable) and the form library are recorded, not run:
 * what is held here is what the tab asks of them, and what it saves.
 */

let mockPermissions: Array<Permission> = [];
const mockUpdateById: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return mockPermissions;
      },
      getProjectPermissions: () => {
        return null;
      },
      getGlobalPermissions: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return false;
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      updateById: (...args: Array<unknown>): unknown => {
        return mockUpdateById(...args);
      },
    },
  };
});

interface CapturedTable {
  query: { siteId: ObjectID; isArchived: boolean };
  refreshToggle: string;
  disableCreate: boolean;
  isDeleteable: boolean;
  title: string;
  noItemsMessage: string;
  emptyState: EmptyStateOptions;
  cardButtons: Array<CardButtonSchema>;
  actionButtons: Array<{
    title: string;
    disabled: boolean;
    tooltip?: string;
    getConfirmation: (monitor: Monitor) => {
      title: string;
      description: string;
    };
    onClick: (
      monitor: Monitor,
      onCompleteAction: () => void,
      onError: (err: Error) => void,
      context: { refresh: () => void },
    ) => Promise<void>;
  }>;
}

interface CapturedDialog {
  isLoading: boolean;
  error?: string;
  onSubmit: (values: { monitorIds: Array<string> }) => Promise<void>;
  formProps: {
    initialValues: { monitorIds: Array<string> };
    fields: Array<{
      dropdownModal: { type: unknown; query: MonitorsToAddQuery };
    }>;
  };
}

let capturedTable: CapturedTable | null = null;
let capturedDialog: CapturedDialog | null = null;

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorTable",
  () => {
    return {
      __esModule: true,
      default: (props: CapturedTable): null => {
        capturedTable = props;
        return null;
      },
    };
  },
);

jest.mock("../../../UI/Components/FormModal/BasicFormModal", () => {
  return {
    __esModule: true,
    default: (props: CapturedDialog): ReactElement => {
      capturedDialog = props;
      return <div data-testid="add-dialog">{props.error}</div>;
    },
  };
});

import SiteMonitorsNote from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteMonitorsNote";
import { MonitorsToAddQuery } from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteMonitors";
import NetworkSiteMonitors from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkSite/View/Monitors";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { CardButtonSchema } from "../../../UI/Components/Card/Card";
import EmptyStateOptions from "../../../UI/Components/ModelTable/EmptyStateOptions";
import { TableEmptyStateAction } from "../../../UI/Components/Table/TableEmptyState";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SITE_ID: string = "33333333-3333-4333-8333-333333333333";
const SERVER: string = "55555555-5555-4555-8555-555555555551";
const TILL: string = "55555555-5555-4555-8555-555555555552";
const WEBSITE: string = "55555555-5555-4555-8555-555555555553";
const REFUSED: string = "You do not have permission to edit this monitor.";

let navigatedTo: Array<string> = [];

function monitorNamed(id: string, name: string): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = id;
  monitor.name = name;
  return monitor;
}

function openTab(): CapturedTable {
  render(
    <NetworkSiteMonitors
      pageRoute={new Route("/dashboard/network-sites")}
      currentProject={null}
      hasPaymentMethod={true}
    />,
  );

  return capturedTable!;
}

function cardButton(title: string): CardButtonSchema | undefined {
  return capturedTable!.cardButtons.find((button: CardButtonSchema) => {
    return button.title === title;
  });
}

// What was saved: which monitor, and where it is now.
function saved(): Array<[string, unknown]> {
  return mockUpdateById.mock.calls.map(
    (call: Array<unknown>): [string, unknown] => {
      const update: { modelType: unknown; id: ObjectID; data: unknown } =
        call[0] as { modelType: unknown; id: ObjectID; data: unknown };
      expect(update.modelType).toBe(Monitor);
      return [update.id.toString(), update.data];
    },
  );
}

async function openDialog(): Promise<CapturedDialog> {
  await act(async () => {
    cardButton("Add Monitors")!.onClick!();
  });
  expect(screen.getByTestId("add-dialog")).toBeInTheDocument();

  return capturedDialog!;
}

beforeEach(() => {
  mockPermissions = [Permission.ProjectOwner];
  mockUpdateById.mockReset();
  mockUpdateById.mockResolvedValue({});
  capturedTable = null;
  capturedDialog = null;
  navigatedTo = [];
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(Navigation, "navigate").mockImplementation(((to: Route): void => {
    navigatedTo.push(to.toString());
  }) as never);
  window.history.replaceState(
    null,
    "",
    `/dashboard/${PROJECT_ID}/network-sites/view/${SITE_ID}/monitors`,
  );
  Navigation.setLocation(
    window.location as unknown as Parameters<typeof Navigation.setLocation>[0],
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the list", () => {
  test("is of the live monitors at this site, and deletes none", () => {
    const table: CapturedTable = openTab();

    expect(table.query.siteId.toString()).toBe(SITE_ID);
    expect(table.query.isArchived).toBe(false);
    expect(table.isDeleteable).toBe(false);
    expect(table.title).toBe("Monitors at this Site");
    // A site with none says what belongs here, and what it is for.
    expect(table.noItemsMessage).toContain("No monitors at this site yet.");
    expect(table.noItemsMessage).toContain("count toward its health");
  });

  test("a site with none offers the monitors there are first, then a new one", async () => {
    openTab();
    const ways: Array<TableEmptyStateAction> =
      capturedTable!.emptyState.actions!;

    // Both are here: the list adds no Create button of its own.
    expect(capturedTable!.emptyState.hideCreateButton).toBe(true);
    expect(
      ways.map((way: TableEmptyStateAction): string => {
        return way.title;
      }),
    ).toEqual(["Add Monitors", "Create Monitor"]);

    ways[1]!.onClick();
    expect(navigatedTo[0]).toContain(`/monitors/create?siteId=${SITE_ID}`);
    await act(async () => {
      ways[0]!.onClick();
    });
    expect(screen.getByTestId("add-dialog")).toBeInTheDocument();
  });

  test("asks with one object for as long as the page is open: another reads the list again", async () => {
    const before: CapturedTable = openTab();
    await openDialog();

    expect(capturedTable!.query).toBe(before.query);
  });

  test("Create Monitor opens the form with this site picked", () => {
    openTab();
    // The page's own button, not the list's.
    expect(capturedTable!.disableCreate).toBe(true);
    cardButton("Create Monitor")!.onClick!();

    expect(navigatedTo).toHaveLength(1);
    expect(navigatedTo[0]).toMatch(
      new RegExp(`/monitors/create\\?siteId=${SITE_ID}$`),
    );
  });
});

describe("Remove from Site", () => {
  test("says what it does, and only takes the monitor from the site", async () => {
    const remove: CapturedTable["actionButtons"][number] =
      openTab().actionButtons[0]!;
    const server: Monitor = monitorNamed(SERVER, "Store server");
    expect(remove.title).toBe("Remove from Site");
    expect(remove.disabled).toBe(false);
    expect(remove.getConfirmation(server).description).toBe(
      "Store server stops counting toward this site's health, and goes on checking as before.",
    );

    const onComplete: MockFunction = getJestMockFunction();
    const refresh: MockFunction = getJestMockFunction();
    await remove.onClick(server, onComplete, getJestMockFunction(), {
      refresh,
    });

    expect(saved()).toEqual([[SERVER, { siteId: null }]]);
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  test("a refusal is said, and the list is left as it is", async () => {
    mockUpdateById.mockRejectedValue(new Error(REFUSED));
    const onError: MockFunction = getJestMockFunction();
    const refresh: MockFunction = getJestMockFunction();

    await openTab().actionButtons[0]!.onClick(
      monitorNamed(SERVER, "Store server"),
      getJestMockFunction(),
      onError,
      { refresh },
    );

    expect(onError).toHaveBeenCalledTimes(1);
    expect(refresh).not.toHaveBeenCalled();
  });
});

describe("Add Monitors", () => {
  test("offers every live monitor that is not here yet", async () => {
    openTab();
    const picker: CapturedDialog["formProps"]["fields"][number]["dropdownModal"] =
      (await openDialog()).formProps.fields[0]!.dropdownModal;

    expect(picker.type).toBe(Monitor);
    expect(picker.query.siteId.value).toBe(SITE_ID);
    expect(picker.query.isArchived).toBe(false);
  });

  test("puts each at the site, one after another, closes, and the list reads again", async () => {
    const before: string = openTab().refreshToggle;
    let underWay: number = 0;
    let most: number = 0;
    mockUpdateById.mockImplementation(async (): Promise<unknown> => {
      underWay++;
      most = Math.max(most, underWay);
      await Promise.resolve();
      underWay--;
      return {};
    });
    const dialog: CapturedDialog = await openDialog();

    await act(async () => {
      await dialog.onSubmit({ monitorIds: [SERVER, TILL] });
    });

    expect(saved()).toEqual([
      [SERVER, { siteId: SITE_ID }],
      [TILL, { siteId: SITE_ID }],
    ]);
    // Each save works the site's health out again: two at once would race.
    expect(most).toBe(1);
    expect(screen.queryByTestId("add-dialog")).toBeNull();
    expect(capturedTable!.refreshToggle).not.toBe(before);
  });

  test("one refused: the others stay added, the dialog says why, and only that one is left picked", async () => {
    openTab();
    mockUpdateById.mockImplementation(async (update: unknown) => {
      if ((update as { id: ObjectID }).id.toString() === TILL) {
        throw new Error(REFUSED);
      }
      return {};
    });
    const dialog: CapturedDialog = await openDialog();

    await act(async () => {
      await dialog.onSubmit({ monitorIds: [SERVER, TILL, WEBSITE] });
    });

    expect(saved()).toHaveLength(3);
    expect(screen.getByTestId("add-dialog")).toHaveTextContent(
      `Added 2 of 3 monitors. ${REFUSED}`,
    );
    expect(capturedDialog!.formProps.initialValues.monitorIds).toEqual([TILL]);
    expect(capturedDialog!.isLoading).toBe(false);
    expect(capturedTable!.refreshToggle).not.toBe("");
  });

  test("none added: nothing changed, so the list is not read again", async () => {
    openTab();
    mockUpdateById.mockRejectedValue(new Error(REFUSED));
    const dialog: CapturedDialog = await openDialog();

    await act(async () => {
      await dialog.onSubmit({ monitorIds: [SERVER] });
    });

    expect(screen.getByTestId("add-dialog")).toHaveTextContent(
      `Could not add the monitors: ${REFUSED}`,
    );
    expect(capturedTable!.refreshToggle).toBe("");
  });
});

test("for a reader who may not edit monitors, there is no way to move one", () => {
  mockPermissions = [Permission.ProjectMember];
  const isMemberAllowed: boolean = !openTab().actionButtons[0]!.disabled;
  cleanup();
  mockPermissions = [Permission.Viewer, Permission.ReadProjectMonitor];
  const table: CapturedTable = openTab();

  expect(isMemberAllowed).toBe(true);
  expect(table.actionButtons[0]!.disabled).toBe(true);
  expect(table.actionButtons[0]!.tooltip).toBeTruthy();

  for (const title of ["Add Monitors", "Create Monitor"]) {
    const button: CardButtonSchema | undefined = cardButton(title);
    expect(button === undefined || button.disabled === true).toBe(true);
  }

  // Nor under "No monitors at this site yet".
  expect(table.emptyState.actions).toEqual([]);
});

describe("the line on the site's own map", () => {
  function drawNote(monitorStats: {
    total: number;
    healthy: number;
    down: number;
    degraded: number;
    unknown: number;
  }): void {
    render(
      <MemoryRouter>
        <SiteMonitorsNote siteId={SITE_ID} monitorStats={monitorStats} />
      </MemoryRouter>,
    );
  }

  test("says how the monitors here are, and opens them", () => {
    drawNote({ total: 4, healthy: 3, down: 1, degraded: 0, unknown: 0 });

    expect(screen.getByTestId("site-monitors-note")).toHaveTextContent(
      "At this site: 1 offline of 4 monitors",
    );
    expect(
      screen.getByRole("link", { name: "View Monitors" }).getAttribute("href"),
    ).toContain(`/network-sites/view/${SITE_ID}/monitors`);
  });

  test("a site without monitors has none", () => {
    drawNote({ total: 0, healthy: 0, down: 0, degraded: 0, unknown: 0 });

    expect(screen.queryByTestId("site-monitors-note")).toBeNull();
  });
});
