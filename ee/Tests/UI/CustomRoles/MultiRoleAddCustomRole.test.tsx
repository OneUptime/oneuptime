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
const ROLE_ID: string = "20360000-0000-4000-8000-000000000003";
const LABEL_ID: string = "20360000-0000-4000-8000-000000000010";

jest.mock("Common/UI/Utils/Translation", () => {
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

jest.mock("Common/UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID(PROJECT_ID);
      },
    },
  };
});

jest.mock("Common/UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getCurrentRoute: () => {
        return "/dashboard";
      },
    },
  };
});

jest.mock("Common/UI/Utils/PermissionGate", () => {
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

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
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
  formFields?: Array<{
    getCustomElement?: (
      values: Record<string, unknown>,
      customProps: { onChange?: (value: unknown) => void },
    ) => ReactElement;
  }>;
  onCreateSuccess?: (
    createdItem: unknown,
    modalType?: unknown,
  ) => Promise<unknown>;
} | null = null;

jest.mock("Common/UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: typeof capturedModelTableProps): ReactElement => {
      capturedModelTableProps = props;
      const firstField:
        | NonNullable<NonNullable<typeof props>["formFields"]>[number]
        | undefined = props?.formFields?.[0];

      return (
        <div>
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

import CustomRolePermissionTable from "../../../Dashboard/CustomRoles/CustomRolePermissionTable";
import { RoleAreaId } from "@oneuptime/dashboard/Components/Permission/RoleCatalog";
import { getRolePickerAreaTestId } from "@oneuptime/dashboard/Components/Permission/RolePicker";
import CustomRolePermission from "Common/Models/DatabaseModels/CustomRolePermission";
import Label from "Common/Models/DatabaseModels/Label";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { ModalType } from "Common/UI/Components/ModelTable/BaseModelTable";

function makeLabel(): Label {
  const label: Label = new Label();
  label.id = new ObjectID(LABEL_ID);
  label.name = "prod";
  return label;
}

describe("CustomRolePermissionTable multi-select Add Role (#20360)", () => {
  beforeEach(() => {
    capturedModelTableProps = null;
    createMock.mockReset();
    createMock.mockResolvedValue({ data: {} });
  });

  afterEach(() => {
    cleanup();
  });

  test("creates extra roles with shared scope and labels and falls back to All for Settings", async () => {
    render(
      <CustomRolePermissionTable
        customRoleId={new ObjectID(ROLE_ID)}
        description="Test role"
      />,
    );

    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Incidents)),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.OnCall)),
    );
    fireEvent.click(
      screen.getByTestId(getRolePickerAreaTestId(RoleAreaId.Settings)),
    );

    const primary: CustomRolePermission = new CustomRolePermission();
    primary.permission = Permission.IncidentMember;
    primary.scope = PermissionScope.Labels;
    primary.labels = [makeLabel()];

    await capturedModelTableProps!.onCreateSuccess!(primary, ModalType.Create);

    expect(createMock).toHaveBeenCalledTimes(2);
    const firstExtra: CustomRolePermission = (
      createMock.mock.calls[0]![0] as { model: CustomRolePermission }
    ).model;
    const secondExtra: CustomRolePermission = (
      createMock.mock.calls[1]![0] as { model: CustomRolePermission }
    ).model;

    expect(firstExtra.permission).toBe(Permission.OnCallMember);
    expect(firstExtra.scope).toBe(PermissionScope.Labels);
    expect(firstExtra.labels?.[0]?.id?.toString()).toBe(LABEL_ID);

    expect(secondExtra.permission).toBe(Permission.SettingsMember);
    expect(secondExtra.scope).toBe(PermissionScope.All);
    expect(secondExtra.labels).toBeUndefined();
  });
});
