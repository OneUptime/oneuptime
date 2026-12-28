import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
} from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * The dashboard reads Monitor Groups off the project it has selected (the
 * Monitors menu's Monitor Groups page, a status page's Resources item), and
 * the switch on Settings > Products, under Monitors, saves it without a
 * reload. So the
 * dashboard follows the switch's saves (Utils/SelectedProjectSwitches and
 * UseSelectedProjectSwitches, wired in App.tsx): a save for the selected
 * project swaps in a copy of it with the new value, and the menus follow at
 * once. The Edit dialog this replaced reloaded the whole dashboard instead.
 */

const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

import {
  followSelectedProjectSwitches,
  getProjectWithSwitchedColumn,
  mergeSavedProjectDetails,
  SELECTED_PROJECT_SWITCH_COLUMNS,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/SelectedProjectSwitches";
import EventName from "../../../../App/FeatureSet/Dashboard/src/Utils/EventName";
import ProjectSettingsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/ProjectSettings";
import Route from "../../../Types/API/Route";
import Permission from "../../../Types/Permission";
import GlobalEvents from "../../../UI/Utils/GlobalEvents";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import Toast, { ToastItem } from "../../../UI/Utils/Toast";
import useSelectedProjectSwitches from "../../../../App/FeatureSet/Dashboard/src/Utils/UseSelectedProjectSwitches";
import MonitorGroupsSwitchRow from "../../../../App/FeatureSet/Dashboard/src/Components/MonitorGroup/MonitorGroupsSwitchRow";
import {
  MONITOR_GROUPS_SWITCH_COLUMN,
  MONITOR_GROUPS_SWITCH_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/MonitorGroup/MonitorGroupsSwitchCopy";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../Models/DatabaseModels/Project";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { announceModelSwitchSaved } from "../../../UI/Components/ModelSwitch/ModelSwitchEvents";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "5e5e5e5e-0000-4000-8000-0000000000cc";
const OTHER_PROJECT_ID: string = "6f6f6f6f-0000-4000-8000-0000000000dd";

function makeProject(id: string, monitorGroups?: boolean): Project {
  const project: Project = new Project();
  project._id = id;
  project.name = "Acme";
  project.paymentProviderPlanId = "plan_growth";

  if (monitorGroups !== undefined) {
    project.isFeatureFlagMonitorGroupsEnabled = monitorGroups;
  }

  return project;
}

function announce(data: {
  projectId: string;
  column?: string | undefined;
  value: boolean;
}): void {
  act(() => {
    announceModelSwitchSaved({
      modelType: Project,
      modelId: new ObjectID(data.projectId),
      column: data.column || MONITOR_GROUPS_SWITCH_COLUMN,
      value: data.value,
    });
  });
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the columns the menus read off the selected project", () => {
  test("are Monitor Groups (the menus) and Enable AI (whether AI actions are drawn), both selected by the project list", () => {
    expect(SELECTED_PROJECT_SWITCH_COLUMNS).toEqual([
      "isFeatureFlagMonitorGroupsEnabled",
      "enableAi",
    ]);
  });

  test("a copy with the column switched keeps every other column, and is a new object", () => {
    const project: Project = makeProject(PROJECT_ID, false);

    const updated: Project = getProjectWithSwitchedColumn({
      project: project,
      column: MONITOR_GROUPS_SWITCH_COLUMN,
      value: true,
    });

    expect(updated).not.toBe(project);
    expect(updated).toBeInstanceOf(Project);
    expect(updated.isFeatureFlagMonitorGroupsEnabled).toBe(true);
    expect(updated._id?.toString()).toBe(PROJECT_ID);
    expect(updated.name).toBe("Acme");
    expect(updated.paymentProviderPlanId).toBe("plan_growth");

    // The selected project itself is not changed under the dashboard.
    expect(project.isFeatureFlagMonitorGroupsEnabled).toBe(false);
  });
});

describe("following the switches' saves", () => {
  test("hears a save of a selected-project column for this project, and only that", () => {
    const heard: Array<string> = [];

    const unsubscribe: () => void = followSelectedProjectSwitches({
      projectId: new ObjectID(PROJECT_ID),
      onSaved: (column: string, value: boolean): void => {
        heard.push(`${column}=${value}`);
      },
    });

    announce({ projectId: PROJECT_ID, value: true });
    announce({ projectId: OTHER_PROJECT_ID, value: true });
    announce({
      projectId: PROJECT_ID,
      column: "letCustomerSupportAccessProject",
      value: true,
    });

    expect(heard).toEqual(["isFeatureFlagMonitorGroupsEnabled=true"]);

    unsubscribe();

    announce({ projectId: PROJECT_ID, value: false });

    expect(heard).toEqual(["isFeatureFlagMonitorGroupsEnabled=true"]);
  });

  test("hears Enable AI too, so the selected project follows the AI switch", () => {
    const heard: Array<string> = [];

    const unsubscribe: () => void = followSelectedProjectSwitches({
      projectId: new ObjectID(PROJECT_ID),
      onSaved: (column: string, value: boolean): void => {
        heard.push(`${column}=${value}`);
      },
    });

    announce({ projectId: PROJECT_ID, column: "enableAi", value: false });
    announce({ projectId: OTHER_PROJECT_ID, column: "enableAi", value: true });

    expect(heard).toEqual(["enableAi=false"]);

    unsubscribe();
  });

  test("a copy with Enable AI switched off keeps every other column", () => {
    const project: Project = makeProject(PROJECT_ID, true);
    project.enableAi = true;

    const updated: Project = getProjectWithSwitchedColumn({
      project: project,
      column: "enableAi",
      value: false,
    });

    expect(updated.enableAi).toBe(false);
    expect(updated.isFeatureFlagMonitorGroupsEnabled).toBe(true);
    expect(updated.name).toBe("Acme");
    expect(project.enableAi).toBe(true);
  });
});

describe("useSelectedProjectSwitches", () => {
  test("hands back the selected project with the saved value, as a new project", () => {
    const updates: Array<Project> = [];
    const selected: Project = makeProject(PROJECT_ID, false);

    renderHook(() => {
      useSelectedProjectSwitches({
        selectedProject: selected,
        onProjectUpdated: (project: Project): void => {
          updates.push(project);
        },
      });
    });

    announce({ projectId: PROJECT_ID, value: true });

    expect(updates).toHaveLength(1);
    expect(updates[0]).not.toBe(selected);
    expect(updates[0]!.isFeatureFlagMonitorGroupsEnabled).toBe(true);
    expect(updates[0]!.name).toBe("Acme");
  });

  test("a second save before the next render builds on the first", () => {
    const updates: Array<Project> = [];

    renderHook(() => {
      useSelectedProjectSwitches({
        selectedProject: makeProject(PROJECT_ID, false),
        onProjectUpdated: (project: Project): void => {
          updates.push(project);
        },
      });
    });

    act(() => {
      announceModelSwitchSaved({
        modelType: Project,
        modelId: new ObjectID(PROJECT_ID),
        column: MONITOR_GROUPS_SWITCH_COLUMN,
        value: true,
      });
      announceModelSwitchSaved({
        modelType: Project,
        modelId: new ObjectID(PROJECT_ID),
        column: MONITOR_GROUPS_SWITCH_COLUMN,
        value: false,
      });
    });

    expect(
      updates.map((project: Project): boolean | undefined => {
        return project.isFeatureFlagMonitorGroupsEnabled;
      }),
    ).toEqual([true, false]);
    expect(updates[1]!.name).toBe("Acme");
  });

  test("ignores another project's saves, and stops listening for a project no longer selected", () => {
    const updates: Array<Project> = [];
    const onProjectUpdated: (project: Project) => void = (
      project: Project,
    ): void => {
      updates.push(project);
    };

    interface HookProps {
      selectedProject: Project | null;
    }

    const initialProps: HookProps = {
      selectedProject: makeProject(PROJECT_ID, false),
    };

    const { rerender } = renderHook(
      (props: HookProps) => {
        useSelectedProjectSwitches({
          selectedProject: props.selectedProject,
          onProjectUpdated: onProjectUpdated,
        });
      },
      { initialProps: initialProps },
    );

    announce({ projectId: OTHER_PROJECT_ID, value: true });

    expect(updates).toEqual([]);

    rerender({ selectedProject: makeProject(OTHER_PROJECT_ID, false) });

    announce({ projectId: PROJECT_ID, value: true });

    expect(updates).toEqual([]);

    announce({ projectId: OTHER_PROJECT_ID, value: true });

    expect(updates).toHaveLength(1);
    expect(updates[0]!._id?.toString()).toBe(OTHER_PROJECT_ID);

    rerender({ selectedProject: null });

    announce({ projectId: OTHER_PROJECT_ID, value: false });

    expect(updates).toHaveLength(1);
  });
});

describe("the Monitor Groups switch and the menus", () => {
  beforeEach(() => {
    getItemMock.mockReset();
    getItemMock.mockImplementation(async (): Promise<Project> => {
      return makeProject(PROJECT_ID, false);
    });

    updateByIdMock.mockReset();
    updateByIdMock.mockImplementation(async (): Promise<unknown> => {
      return {};
    });

    getJestSpyOn(PermissionGate, "checkColumnUpdate").mockImplementation(
      (): PermissionGateResult => {
        return { isAllowed: true };
      },
    );
    getJestSpyOn(ProjectUtil, "getCurrentPlan").mockReturnValue(null);
  });

  /*
   * A stand-in for App.tsx and the Monitors menu: the selected project in
   * state, followed by the hook, and a menu that shows Monitor Groups when
   * the project has them on - the way Pages/Monitor/SideMenu reads it. The
   * switch reads the same project, as Settings > Products hands it in.
   */
  const Dashboard: () => ReactElement = (): ReactElement => {
    const [selectedProject, setSelectedProject] = useState<Project | null>(
      makeProject(PROJECT_ID, false),
    );

    useSelectedProjectSwitches({
      selectedProject: selectedProject,
      onProjectUpdated: setSelectedProject,
    });

    return (
      <div>
        <nav data-testid="monitors-menu">
          All Monitors
          {selectedProject?.isFeatureFlagMonitorGroupsEnabled
            ? " | Monitor Groups"
            : ""}
        </nav>
        {selectedProject ? (
          <MonitorGroupsSwitchRow project={selectedProject} />
        ) : (
          <></>
        )}
      </div>
    );
  };

  test("flipping it on puts Monitor Groups in the menu without a reload, and flipping it off takes it out", async () => {
    render(<Dashboard />);

    await act(async () => {
      for (let i: number = 0; i < 8; i++) {
        await Promise.resolve();
      }
    });

    expect(screen.getByTestId("monitors-menu")).toHaveTextContent(
      "All Monitors",
    );
    expect(screen.getByTestId("monitors-menu")).not.toHaveTextContent(
      "Monitor Groups",
    );

    const control: HTMLElement = screen.getByTestId(
      MONITOR_GROUPS_SWITCH_TEST_ID,
    );

    fireEvent.click(control);

    await act(async () => {
      for (let i: number = 0; i < 8; i++) {
        await Promise.resolve();
      }
    });

    expect(screen.getByTestId("monitors-menu")).toHaveTextContent(
      "Monitor Groups",
    );

    fireEvent.click(control);

    await act(async () => {
      for (let i: number = 0; i < 8; i++) {
        await Promise.resolve();
      }
    });

    expect(screen.getByTestId("monitors-menu")).not.toHaveTextContent(
      "Monitor Groups",
    );
  });

  test("the switch follows a save made elsewhere, as the menu does", async () => {
    render(<Dashboard />);

    const control: HTMLElement = screen.getByTestId(
      MONITOR_GROUPS_SWITCH_TEST_ID,
    );

    expect(control).toHaveAttribute("aria-checked", "false");

    await act(async () => {
      announceModelSwitchSaved({
        modelType: Project,
        modelId: new ObjectID(PROJECT_ID),
        column: MONITOR_GROUPS_SWITCH_COLUMN,
        value: true,
        source: "another-place",
      });
      await Promise.resolve();
    });

    expect(control).toHaveAttribute("aria-checked", "true");
    expect(screen.getByTestId("monitors-menu")).toHaveTextContent(
      "Monitor Groups",
    );
    expect(updateByIdMock).not.toHaveBeenCalled();
  });
});

describe("zero-reload project rename in Settings > Project (#11991)", () => {
  test("mergeSavedProjectDetails updates name while keeping existing project columns intact", () => {
    const existing: Project = makeProject(PROJECT_ID, true);
    existing.enableAi = true;

    const savedPartial: Project = new Project();
    savedPartial._id = PROJECT_ID;
    savedPartial.name = "Acme Platform";

    const merged: Project = mergeSavedProjectDetails(existing, savedPartial);

    expect(merged).not.toBe(existing);
    expect(merged.name).toBe("Acme Platform");
    expect(merged._id?.toString()).toBe(PROJECT_ID);
    expect(merged.paymentProviderPlanId).toBe("plan_growth");
    expect(merged.isFeatureFlagMonitorGroupsEnabled).toBe(true);
    expect(merged.enableAi).toBe(true);
  });

  test("saving Project Details updates ProjectUtil and dispatches PROJECT_UPDATED without calling Navigation.reload", async () => {
    Toast.dismissAll();
    const initialProject: Project = makeProject(PROJECT_ID, true);
    const setCurrentProjectSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      ProjectUtil,
      "setCurrentProject",
    ).mockImplementation(() => {});
    getJestSpyOn(ProjectUtil, "getCurrentProject").mockReturnValue(
      initialProject,
    );
    getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
      new ObjectID(PROJECT_ID),
    );
    getJestSpyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: true,
    });
    getJestSpyOn(PermissionGate, "checkColumnUpdate").mockReturnValue({
      isAllowed: true,
    });
    getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue([
      Permission.ProjectOwner,
    ]);
    getJestSpyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);
    getJestSpyOn(ProjectUtil, "getCurrentPlan").mockReturnValue(null);
    const reloadSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      Navigation,
      "reload",
    ).mockImplementation(() => {});
    const updatedEvents: Array<Project> = [];
    const listener: (event: CustomEvent) => void = (
      event: CustomEvent,
    ): void => {
      const payload: JSONObject | undefined = event?.detail?.project as
        | JSONObject
        | undefined;
      if (payload) {
        updatedEvents.push(BaseModel.fromJSON(payload, Project) as Project);
      }
    };
    GlobalEvents.addEventListener(EventName.PROJECT_UPDATED, listener);

    const renamedProject: Project = makeProject(PROJECT_ID, true);
    renamedProject.name = "Renamed Acme";
    getItemMock.mockResolvedValue(initialProject);
    updateByIdMock.mockResolvedValue({ data: renamedProject });
    createOrUpdateMock.mockResolvedValue({ data: renamedProject });

    try {
      render(
        <ProjectSettingsPage
          pageRoute={new Route("/dashboard/settings")}
          currentProject={initialProject}
          hasPaymentMethod={true}
        />,
      );

      await act(async () => {
        for (let i: number = 0; i < 6; i++) {
          await Promise.resolve();
        }
      });

      const editButton: HTMLElement = screen.getByRole("button", {
        name: /Edit/i,
      });
      await act(async () => {
        fireEvent.click(editButton);
        for (let i: number = 0; i < 6; i++) {
          await Promise.resolve();
        }
      });

      const nameInput: HTMLElement =
        screen.getByPlaceholderText("Project Name");
      await act(async () => {
        fireEvent.change(nameInput, { target: { value: "Renamed Acme" } });
      });

      const saveButton: HTMLElement = screen.getByRole("button", {
        name: /Save/i,
      });
      await act(async () => {
        fireEvent.click(saveButton);
        for (let i: number = 0; i < 8; i++) {
          await Promise.resolve();
        }
      });

      expect(reloadSpy).not.toHaveBeenCalled();
      expect(setCurrentProjectSpy).toHaveBeenCalledTimes(1);
      const updated: Project = setCurrentProjectSpy.mock
        .calls[0]![0] as Project;
      expect(updated.name).toBe("Renamed Acme");
      expect(updated.paymentProviderPlanId).toBe("plan_growth");
      expect(updatedEvents).toHaveLength(1);
      expect(updatedEvents[0]!.name).toBe("Renamed Acme");
      expect(
        Toast.getToasts().some((t: ToastItem): boolean => {
          return t.title === "Changes saved";
        }),
      ).toBe(true);
    } finally {
      GlobalEvents.removeEventListener(EventName.PROJECT_UPDATED, listener);
      Toast.dismissAll();
    }
  });
});
