import "@testing-library/jest-dom";
import {
  cleanup,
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
import type { Mock } from "jest-mock";

const PROJECT_ID: string = "20359000-0000-4000-8000-000000000001";
const ROLE_ID: string = "20359000-0000-4000-8000-000000000002";
const LABEL_PROD_ID: string = "20359000-0000-4000-8000-000000000010";
const PREFIX: string = "custom-role-product-access";

const deniedPermissions: Set<string> = new Set<string>();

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
      hasPermissionSnapshot: () => {
        return true;
      },
    },
  };
});

jest.mock("../../../UI/Utils/GrantablePermission", () => {
  return {
    __esModule: true,
    isUnrestrictedPermission: (perm: {
      labelIds?: Array<unknown>;
      scope?: string;
    }) => {
      return (
        (!perm.labelIds || perm.labelIds.length === 0) && perm.scope !== "Owned"
      );
    },
    default: {
      canCurrentUserGrant: (permission: string) => {
        return !deniedPermissions.has(permission);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/NavigationItems",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { moreMenuItems: [] };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/UseProjectProducts",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { answer: { hidden: [] } };
      },
    };
  },
);

jest.mock("../../../UI/Components/Dropdown/Dropdown", () => {
  return {
    __esModule: true,
    default: (props: {
      options: Array<{ value: string; label: string }>;
      value?:
        | { value: string; label: string }
        | Array<{ value: string; label: string }>;
      isMultiSelect?: boolean;
      ariaLabel?: string;
      placeholder?: string;
      onFocus?: () => void;
      onChange?: (val: unknown) => void;
    }): ReactElement => {
      const selectedValues: Array<string> = Array.isArray(props.value)
        ? props.value.map((v: { value: string; label: string }): string => {
            return v.value;
          })
        : props.value
          ? [props.value.value]
          : [];

      return (
        <div
          data-testid={`mock-dropdown-${props.ariaLabel || props.placeholder || "default"}`}
          data-selected={selectedValues.join(",")}
        >
          {props.options.map((opt: { value: string; label: string }) => {
            const isSelected: boolean = selectedValues.includes(opt.value);
            return (
              <button
                key={opt.value}
                type="button"
                aria-pressed={isSelected}
                onClick={() => {
                  if (props.isMultiSelect) {
                    const next: Array<string> = isSelected
                      ? selectedValues.filter((v: string): boolean => {
                          return v !== opt.value;
                        })
                      : [...selectedValues, opt.value];
                    props.onChange?.(next);
                  } else {
                    props.onChange?.(opt.value);
                  }
                }}
              >
                {opt.label}
              </button>
            );
          })}
        </div>
      );
    },
  };
});

let nextId: number = 1;
let storedRows: Array<CustomRolePermission> = [];

const getListMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();
const createMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();
const updateByIdMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();
const deleteItemMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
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

import CustomRoleProductAccess from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/CustomRoleProductAccess";
import CustomRolePermission from "../../../Models/DatabaseModels/CustomRolePermission";
import Label from "../../../Models/DatabaseModels/Label";
import Color from "../../../Types/Color";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";

function makeLabel(id: string, name: string, hex: string): Label {
  const label: Label = new Label();
  label.id = new ObjectID(id);
  label.name = name;
  label.color = new Color(hex);
  return label;
}

describe("ProductAccessMatrix bulk edit and Custom Role templates (#20359)", () => {
  beforeEach(() => {
    nextId = 1;
    storedRows = [];
    deniedPermissions.clear();
    getListMock.mockReset();
    createMock.mockReset();
    updateByIdMock.mockReset();
    deleteItemMock.mockReset();

    getListMock.mockImplementation(async (arg: unknown) => {
      const req: { modelType?: { new (): unknown } } = arg as {
        modelType?: { new (): unknown };
      };

      if (req.modelType === Label) {
        return {
          data: [makeLabel(LABEL_PROD_ID, "prod", "#ef4444")],
          count: 1,
        };
      }

      return { data: storedRows, count: storedRows.length };
    });

    createMock.mockImplementation(async () => {
      const id: string = `20359000-0000-4000-8000-${String(nextId++).padStart(12, "0")}`;
      return { data: { id: new ObjectID(id) } };
    });
    updateByIdMock.mockResolvedValue({ data: {} });
    deleteItemMock.mockResolvedValue({});
  });

  afterEach(() => {
    cleanup();
  });

  test("Custom Roles expose Project Member (by product) preset and apply all 37 operational products", async () => {
    render(<CustomRoleProductAccess customRoleId={new ObjectID(ROLE_ID)} />);

    const presetCard: HTMLElement = await screen.findByTestId(
      `${PREFIX}-preset-project-member-by-product`,
    );
    expect(presetCard).toHaveTextContent("Project Member (by product)");

    fireEvent.click(
      screen.getByTestId(`${PREFIX}-preset-project-member-by-product-button`),
    );

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(37);
    });

    const createdPermissions: Array<string> = createMock.mock.calls.map(
      (call: Array<unknown>) => {
        const arg: { model: CustomRolePermission } = call[0] as {
          model: CustomRolePermission;
        };
        return arg.model.permission!;
      },
    );
    expect(createdPermissions).toContain(Permission.MonitorMember);
    expect(createdPermissions).toContain(Permission.StatusPageMember);
    expect(createdPermissions).toContain(Permission.LlmObservabilityViewer);
    expect(createdPermissions).not.toContain(Permission.SettingsMember);
    expect(createdPermissions).not.toContain(Permission.BillingMember);
  });

  test("bulk edit creates Operational products minus Status Pages scoped to a specific label", async () => {
    render(<CustomRoleProductAccess customRoleId={new ObjectID(ROLE_ID)} />);

    fireEvent.click(await screen.findByTestId(`${PREFIX}-bulk-toggle`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-bulk-select-operational`));

    expect(screen.getByTestId(`${PREFIX}-bulk-count`)).toHaveTextContent(
      "37 products selected",
    );

    // Uncheck Status Pages.
    fireEvent.click(screen.getByTestId(`${PREFIX}-status-pages-select`));
    expect(screen.getByTestId(`${PREFIX}-bulk-count`)).toHaveTextContent(
      "36 products selected",
    );

    // Pick Specific labels: Apply stays disabled until at least one label is picked.
    const bulkScope: HTMLElement = screen.getByTestId(`${PREFIX}-bulk-scope`);
    fireEvent.click(
      within(bulkScope).getByRole("button", { name: "Specific labels" }),
    );
    expect(screen.getByTestId(`${PREFIX}-bulk-apply`)).toBeDisabled();
    expect(
      screen.getByTestId(`${PREFIX}-bulk-labels-hint`),
    ).toBeInTheDocument();

    const bulkLabels: HTMLElement = await screen.findByTestId(
      `${PREFIX}-bulk-labels`,
    );
    fireEvent.click(
      await within(bulkLabels).findByRole("button", { name: "prod" }),
    );

    expect(screen.getByTestId(`${PREFIX}-bulk-apply`)).not.toBeDisabled();
    fireEvent.click(screen.getByTestId(`${PREFIX}-bulk-apply`));

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(36);
    });

    const createdModels: Array<CustomRolePermission> =
      createMock.mock.calls.map((call: Array<unknown>) => {
        return (call[0] as { model: CustomRolePermission }).model;
      });
    expect(
      createdModels.some((m: CustomRolePermission) => {
        return m.permission === Permission.StatusPageMember;
      }),
    ).toBe(false);

    const monitorModel: CustomRolePermission | undefined = createdModels.find(
      (m: CustomRolePermission) => {
        return m.permission === Permission.MonitorMember;
      },
    );
    expect(monitorModel?.scope).toBe(PermissionScope.Labels);
    expect(monitorModel?.labels?.[0]?.id?.toString()).toBe(LABEL_PROD_ID);
  });

  test("bulk edit skips ungrantable products and reports how many were skipped", async () => {
    deniedPermissions.add(Permission.AlertMember);
    deniedPermissions.add(Permission.IncidentMember);

    render(<CustomRoleProductAccess customRoleId={new ObjectID(ROLE_ID)} />);

    fireEvent.click(await screen.findByTestId(`${PREFIX}-bulk-toggle`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-monitors-select`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-alerts-select`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-incidents-select`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-bulk-apply`));

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });
    expect(
      await screen.findByTestId(`${PREFIX}-bulk-skipped`),
    ).toHaveTextContent("Skipped 2 products you cannot grant.");
  });

  test("bulk edit clears selected rows when Level is set to No access", async () => {
    const monRow: CustomRolePermission = new CustomRolePermission();
    monRow.id = new ObjectID("20359000-0000-4000-8000-000000000101");
    monRow.permission = Permission.MonitorMember;
    monRow.scope = PermissionScope.All;

    const incRow: CustomRolePermission = new CustomRolePermission();
    incRow.id = new ObjectID("20359000-0000-4000-8000-000000000102");
    incRow.permission = Permission.IncidentMember;
    incRow.scope = PermissionScope.All;

    storedRows = [monRow, incRow];

    render(<CustomRoleProductAccess customRoleId={new ObjectID(ROLE_ID)} />);

    fireEvent.click(await screen.findByTestId(`${PREFIX}-bulk-toggle`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-monitors-select`));
    fireEvent.click(screen.getByTestId(`${PREFIX}-incidents-select`));

    const bulkLevel: HTMLElement = screen.getByTestId(`${PREFIX}-bulk-level`);
    fireEvent.click(
      within(bulkLevel).getByRole("button", { name: "No access" }),
    );
    fireEvent.click(screen.getByTestId(`${PREFIX}-bulk-apply`));

    await waitFor(() => {
      expect(deleteItemMock).toHaveBeenCalledTimes(2);
    });
  });
});
