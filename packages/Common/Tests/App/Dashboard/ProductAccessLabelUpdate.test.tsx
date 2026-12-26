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

const PROJECT_ID: string = "20358000-0000-4000-8000-000000000001";
const ROLE_ID: string = "20358000-0000-4000-8000-000000000002";
const TEAM_ID: string = "20358000-0000-4000-8000-000000000003";
const KEY_ID: string = "20358000-0000-4000-8000-000000000004";
const LABEL_PROD_ID: string = "20358000-0000-4000-8000-000000000010";
const LABEL_EU_ID: string = "20358000-0000-4000-8000-000000000011";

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
      canCurrentUserGrant: () => {
        return true;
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
          <button
            type="button"
            onClick={() => {
              props.onFocus?.();
            }}
          >
            open
          </button>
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

import ApiKeyProductAccess from "../../../../App/FeatureSet/Dashboard/src/Components/ApiKey/ApiKeyProductAccess";
import CustomRoleProductAccess from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/CustomRoleProductAccess";
import {
  buildProductAccessLabelRefs,
  serializeLabelIdsForUpdate,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/ProductAccessLabelSerializer";
import TeamProductAccess from "../../../../App/FeatureSet/Dashboard/src/Components/Team/TeamProductAccess";
import Label from "../../../Models/DatabaseModels/Label";
import Color from "../../../Types/Color";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

function makeLabel(id: string, name: string, hex: string): Label {
  const label: Label = new Label();
  label.id = new ObjectID(id);
  label.name = name;
  label.color = new Color(hex);
  return label;
}

describe("ProductAccessLabelSerializer (#20358)", () => {
  test("serializes label IDs as typed Label JSON objects, deduplicated and trimmed", () => {
    const serialized: Array<JSONObject> = serializeLabelIdsForUpdate([
      LABEL_PROD_ID,
      ` ${LABEL_PROD_ID} `,
      "",
      LABEL_EU_ID,
    ]);

    expect(serialized).toEqual([{ _id: LABEL_PROD_ID }, { _id: LABEL_EU_ID }]);
  });

  test("builds optimistic label refs preserving name and color metadata", () => {
    const refs: ReturnType<typeof buildProductAccessLabelRefs> =
      buildProductAccessLabelRefs(
        [LABEL_PROD_ID, LABEL_PROD_ID, LABEL_EU_ID],
        [{ id: LABEL_PROD_ID, name: "prod", color: "#ef4444" }],
      );

    expect(refs).toEqual([
      { id: LABEL_PROD_ID, name: "prod", color: "#ef4444" },
      { id: LABEL_EU_ID },
    ]);
  });
});

describe.each([
  {
    name: "CustomRoleProductAccess",
    prefix: "custom-role-product-access",
    renderSurface: (): ReactElement => {
      return <CustomRoleProductAccess customRoleId={new ObjectID(ROLE_ID)} />;
    },
    expectsScopeField: true,
  },
  {
    name: "TeamProductAccess",
    prefix: "team-product-access",
    renderSurface: (): ReactElement => {
      return <TeamProductAccess teamId={new ObjectID(TEAM_ID)} />;
    },
    expectsScopeField: true,
  },
  {
    name: "ApiKeyProductAccess",
    prefix: "api-key-product-access",
    renderSurface: (): ReactElement => {
      return <ApiKeyProductAccess apiKeyId={new ObjectID(KEY_ID)} />;
    },
    expectsScopeField: false,
  },
])(
  "$name label scope update flow (#20358)",
  ({
    name,
    prefix,
    renderSurface,
    expectsScopeField,
  }: {
    name: string;
    prefix: string;
    renderSurface: () => ReactElement;
    expectsScopeField: boolean;
  }) => {
    beforeEach(() => {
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
            data: [
              makeLabel(LABEL_PROD_ID, "prod", "#ef4444"),
              makeLabel(LABEL_EU_ID, "eu", "#3b82f6"),
            ],
            count: 2,
          };
        }

        return { data: [], count: 0 };
      });

      createMock.mockResolvedValue({
        data: { id: new ObjectID("20358000-0000-4000-8000-000000000099") },
      });
      updateByIdMock.mockResolvedValue({ data: {} });
      deleteItemMock.mockResolvedValue({});
    });

    afterEach(() => {
      cleanup();
    });

    test(`${name}: creates at All, updates to Specific labels with typed Label objects, and clears back to All`, async () => {
      render(renderSurface());

      const monitorsRow: HTMLElement = await screen.findByTestId(
        `${prefix}-monitors`,
      );

      // Set Monitors -> Member (creates at All resources).
      fireEvent.click(
        within(
          within(monitorsRow).getByTestId(`${prefix}-monitors-level`),
        ).getByRole("button", { name: "Member" }),
      );

      await waitFor(() => {
        expect(createMock).toHaveBeenCalledTimes(1);
      });

      // Switch Scope -> Specific labels: shows hint and waits for at least one label.
      fireEvent.click(
        within(
          within(monitorsRow).getByTestId(`${prefix}-monitors-scope`),
        ).getByRole("button", { name: "Specific labels" }),
      );

      expect(
        await screen.findByTestId(`${prefix}-monitors-labels-hint`),
      ).toHaveTextContent("Pick at least one label to apply this scope.");
      expect(updateByIdMock).not.toHaveBeenCalled();

      // Pick "prod" label: sends typed Label object via ModelAPI.updateById.
      const labelsDropdown: HTMLElement = await screen.findByTestId(
        `${prefix}-monitors-labels`,
      );
      fireEvent.click(
        await within(labelsDropdown).findByRole("button", { name: "prod" }),
      );

      await waitFor(() => {
        expect(updateByIdMock).toHaveBeenCalledTimes(1);
      });

      const updateArg: { data: Record<string, unknown> } = updateByIdMock.mock
        .calls[0]![0] as { data: Record<string, unknown> };
      expect(updateArg.data["labels"]).toEqual([{ _id: LABEL_PROD_ID }]);
      if (expectsScopeField) {
        expect(updateArg.data["scope"]).toBe(PermissionScope.Labels);
      }

      // Row stays on Specific labels with prod selected (does not revert to All resources).
      await waitFor(() => {
        expect(
          screen.queryByTestId(`${prefix}-monitors-labels-hint`),
        ).toBeNull();
      });
      expect(
        within(labelsDropdown).getByTestId("mock-dropdown-Labels"),
      ).toHaveAttribute("data-selected", LABEL_PROD_ID);

      // Switch back to All resources: sends empty labels array.
      fireEvent.click(
        within(
          within(monitorsRow).getByTestId(`${prefix}-monitors-scope`),
        ).getByRole("button", { name: "All resources" }),
      );

      await waitFor(() => {
        expect(updateByIdMock).toHaveBeenCalledTimes(2);
      });

      const clearArg: { data: Record<string, unknown> } = updateByIdMock.mock
        .calls[1]![0] as { data: Record<string, unknown> };
      expect(clearArg.data["labels"]).toEqual([]);
      if (expectsScopeField) {
        expect(clearArg.data["scope"]).toBe(PermissionScope.All);
      }
    });

    test(`${name}: shows error and reverts selection when updateById fails`, async () => {
      updateByIdMock.mockRejectedValueOnce(new Error("Server rejected update"));

      render(renderSurface());

      const monitorsRow: HTMLElement = await screen.findByTestId(
        `${prefix}-monitors`,
      );

      fireEvent.click(
        within(
          within(monitorsRow).getByTestId(`${prefix}-monitors-level`),
        ).getByRole("button", { name: "Member" }),
      );
      await waitFor(() => {
        expect(createMock).toHaveBeenCalledTimes(1);
      });

      fireEvent.click(
        within(
          within(monitorsRow).getByTestId(`${prefix}-monitors-scope`),
        ).getByRole("button", { name: "Specific labels" }),
      );
      const labelsDropdown: HTMLElement = await screen.findByTestId(
        `${prefix}-monitors-labels`,
      );
      fireEvent.click(
        await within(labelsDropdown).findByRole("button", { name: "prod" }),
      );

      expect(
        await screen.findByTestId(`${prefix}-monitors-error`),
      ).toHaveAttribute("role", "alert");
      expect(
        within(
          within(monitorsRow).getByTestId(`${prefix}-monitors-scope`),
        ).getByTestId("mock-dropdown-Scope"),
      ).toHaveAttribute("data-selected", PermissionScope.All);
    });
  },
);
