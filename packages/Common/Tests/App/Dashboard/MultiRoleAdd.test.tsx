import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

const PROJECT_ID: string = "20360000-0000-4000-8000-000000000001";
const TEAM_ID: string = "20360000-0000-4000-8000-000000000002";
const KEY_ID: string = "20360000-0000-4000-8000-000000000004";
const LABEL_ID: string = "20360000-0000-4000-8000-000000000010";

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

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getCurrentRoute: () => {
        return "/dashboard";
      },
    },
  };
});

jest.mock("../../../UI/Utils/PermissionGate", () => {
  return {
    __esModule: true,
    ModelAction: {
      Create: "Create",
      Read: "Read",
      Update: "Update",
      Delete: "Delete",
    },
    default: {
      check: () => {
        return { isAllowed: true };
      },
      gateCardButton: (btn: unknown) => {
        return btn;
      },
      hasPermissionSnapshot: () => {
        return false;
      },
    },
  };
});

const createMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
    },
  };
});

let capturedModelTableProps: {
  cardProps?: {
    buttons?: Array<{ title: string; onClick: () => void }>;
  };
  formFields?: Array<{
    field?: Record<string, unknown>;
    description?: string;
    getCustomElement?: (
      values: Record<string, unknown>,
      customProps: { onChange?: (value: unknown) => void },
    ) => ReactElement;
  }>;
  onCreateSuccess?: (
    createdItem: unknown,
    modalType?: unknown,
  ) => Promise<unknown>;
  onBeforeEdit?: (item: unknown) => Promise<unknown>;
} | null = null;

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: typeof capturedModelTableProps): ReactElement => {
      capturedModelTableProps = props;
      const roleField: NonNullable<typeof props>["formFields"] | undefined =
        props?.formFields;
      const firstField: NonNullable<typeof roleField>[number] | undefined =
        roleField?.[0];

      return (
        <div>
          {(props?.cardProps?.buttons || []).map(
            (btn: { title: string; onClick: () => void }) => {
              return (
                <button key={btn.title} type="button" onClick={btn.onClick}>
                  {btn.title}
                </button>
              );
            },
          )}
          {firstField?.getCustomElement ? (
            <div data-testid="captured-picker">
              {firstField.getCustomElement({}, { onChange: (): void => {} })}
            </div>
          ) : (
            <></>
          )}
        </div>
      );
    },
  };
});

import ApiKeyPermissionTable, {
  ApiKeyPermissionType,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ApiKey/ApiKeyPermissionTable";
import {
  RoleAreaId,
  RoleReach,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/RoleCatalog";
import {
  getRolePickerAreaTestId,
  ROLE_PICKER_REACH_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/RolePicker";
import TeamPermissionTable, {
  PermissionType,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Team/TeamPermissionTable";
import ApiKeyPermission from "../../../Models/DatabaseModels/ApiKeyPermission";
import Label from "../../../Models/DatabaseModels/Label";
import Project from "../../../Models/DatabaseModels/Project";
import TeamPermission from "../../../Models/DatabaseModels/TeamPermission";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { ModalType } from "../../../UI/Components/ModelTable/BaseModelTable";

function makeProject(): Project {
  const project: Project = new Project();
  project._id = PROJECT_ID;
  project.id = new ObjectID(PROJECT_ID);
  return project;
}

function makeLabel(): Label {
  const label: Label = new Label();
  label.id = new ObjectID(LABEL_ID);
  label.name = "prod";
  return label;
}

describe("Multi-select Add Role across Teams and API Keys (#20360)", () => {
  beforeEach(() => {
    capturedModelTableProps = null;
    createMock.mockReset();
    createMock.mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  test("TeamPermissionTable (Allow) creates extra roles with shared Label scope and falls back to All for Settings roles", async () => {
    render(
      <TeamPermissionTable
        teamId={new ObjectID(TEAM_ID)}
        permissionType={PermissionType.AllowPermissions}
        currentProject={makeProject()}
      />,
    );

    // Switch to One area and select 3 roles via the real RolePicker.
    fireEvent.click(
      screen.getByTestId(`${ROLE_PICKER_REACH_TEST_ID}-${RoleReach.OneArea}`),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Monitors)),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Incidents)),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Settings)),
    );

    const primary: TeamPermission = new TeamPermission();
    primary.permission = Permission.MonitorMember;
    primary.scope = PermissionScope.Labels;
    primary.labels = [makeLabel()];

    await capturedModelTableProps!.onCreateSuccess!(primary, ModalType.Create);

    expect(createMock).toHaveBeenCalledTimes(2);
    const firstExtra: TeamPermission = (
      createMock.mock.calls[0]![0] as { model: TeamPermission }
    ).model;
    const secondExtra: TeamPermission = (
      createMock.mock.calls[1]![0] as { model: TeamPermission }
    ).model;

    expect(firstExtra.permission).toBe(Permission.IncidentMember);
    expect(firstExtra.isBlockPermission).toBe(false);
    expect(firstExtra.scope).toBe(PermissionScope.Labels);
    expect(firstExtra.labels?.[0]?.id?.toString()).toBe(LABEL_ID);

    // SettingsMember is project-wide: scope falls back to All with no labels.
    expect(secondExtra.permission).toBe(Permission.SettingsMember);
    expect(secondExtra.scope).toBe(PermissionScope.All);
    expect(secondExtra.labels).toBeUndefined();
  });

  test("TeamPermissionTable (Block) creates extra blocked roles and never allows Owned scope", async () => {
    render(
      <TeamPermissionTable
        teamId={new ObjectID(TEAM_ID)}
        permissionType={PermissionType.BlockPermissions}
        currentProject={makeProject()}
      />,
    );

    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Monitors)),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Alerts)),
    );

    const primary: TeamPermission = new TeamPermission();
    primary.permission = Permission.MonitorMember;
    primary.scope = PermissionScope.Owned;

    await capturedModelTableProps!.onCreateSuccess!(primary, ModalType.Create);

    expect(createMock).toHaveBeenCalledTimes(1);
    const extra: TeamPermission = (
      createMock.mock.calls[0]![0] as { model: TeamPermission }
    ).model;
    expect(extra.permission).toBe(Permission.AlertMember);
    expect(extra.isBlockPermission).toBe(true);
    expect(extra.scope).toBe(PermissionScope.All);
  });

  test("ApiKeyPermissionTable creates extra roles with labels on Add Role", async () => {
    render(
      <ApiKeyPermissionTable
        apiKeyId={new ObjectID(KEY_ID)}
        permissionType={ApiKeyPermissionType.AllowPermissions}
        currentProject={makeProject()}
      />,
    );

    fireEvent.click(
      screen.getByTestId(`${ROLE_PICKER_REACH_TEST_ID}-${RoleReach.OneArea}`),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Monitors)),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Alerts)),
    );

    const primary: ApiKeyPermission = new ApiKeyPermission();
    primary.permission = Permission.MonitorMember;
    primary.labels = [makeLabel()];

    await capturedModelTableProps!.onCreateSuccess!(primary, ModalType.Create);

    expect(createMock).toHaveBeenCalledTimes(1);
    const extra: ApiKeyPermission = (
      createMock.mock.calls[0]![0] as { model: ApiKeyPermission }
    ).model;
    expect(extra.permission).toBe(Permission.AlertMember);
    expect(extra.isBlockPermission).toBe(false);
    expect(extra.labels?.[0]?.id?.toString()).toBe(LABEL_ID);
  });
});
