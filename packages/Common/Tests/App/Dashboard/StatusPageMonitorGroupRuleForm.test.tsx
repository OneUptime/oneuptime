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
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { UserEvent } from "@testing-library/user-event/dist/types/setup/setup";
import React, { ReactElement } from "react";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { FormType, ModelField } from "../../../UI/Components/Forms/ModelForm";
import ModelFormModal from "../../../UI/Components/ModelFormModal/ModelFormModal";
import { ComponentProps as ModelTableProps } from "../../../UI/Components/ModelTable/ModelTable";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A status page's Monitor Group Rules (Status Pages -> a page -> Rules ->
 * Monitor Group Rules, #13167), drawn for real: the page's own fields in the
 * ModelFormModal, ModelForm and BasicForm its table opens, with only the
 * table around them, the network and the permissions stubbed.
 *
 * The Monitor Group Rules form's twin, asked the same way:
 *
 *   - Match: the conditions a monitor group must meet (at least one);
 *   - Group: where the monitor groups it matches go, then its name - filled
 *     in from that ("Add monitor groups to Website") and following it until
 *     somebody types their own - with how each row is shown and the
 *     description folded under More fields.
 */

configure({ asyncUtilTimeout: 15000 });

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const STATUS_PAGE_ID: string = "3a000000-0000-4000-8000-0000000000a1";
const RULE_ID: string = "66666666-6666-4666-8666-666666666666";
const NEW_ID: string = "55555555-5555-4555-8555-555555555555";

const WEBSITE_GROUP_ID: string = "3b000000-0000-4000-8000-0000000000b1";
const REGIONS_GROUP_ID: string = "3b000000-0000-4000-8000-0000000000b2";
const EU_GROUP_ID: string = "3b000000-0000-4000-8000-0000000000b3";

interface MockTable {
  mode: "create" | "edit";
  // What the page hands its table, for the checks on the table itself.
  props: ModelTableProps<BaseModel> | null;
}

const mockTable: MockTable = { mode: "create", props: null };

const createOrUpdateMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: <TBaseModel extends BaseModel>(
      props: ModelTableProps<TBaseModel>,
    ): ReactElement => {
      mockTable.props = props as unknown as ModelTableProps<BaseModel>;

      const singularName: string =
        props.singularName || new props.modelType().singularName || "";
      const fields: Array<ModelField<TBaseModel>> = props.formFields || [];

      if (mockTable.mode === "edit") {
        // What the real table opens from a row's Edit.
        return (
          <ModelFormModal<TBaseModel>
            title={`Edit ${singularName}`}
            modelType={props.modelType}
            modalWidth={props.createEditModalWidth}
            submitButtonText="Save Changes"
            onClose={() => {}}
            onSuccess={() => {}}
            onBeforeUpdate={props.onBeforeUpdate}
            modelIdToEdit={new ObjectID(RULE_ID)}
            formProps={{
              id: `edit-${props.modelType.name}-form`,
              name: `edit-${props.modelType.name}-form`,
              modelType: props.modelType,
              fields: fields.filter(
                (field: ModelField<TBaseModel>): boolean => {
                  return !field.doNotShowWhenEditing;
                },
              ),
              steps: props.formSteps || [],
              formType: FormType.Update,
              allowAnyStepNavigation: true,
            }}
          />
        );
      }

      // What the real table opens from its Create button.
      return (
        <ModelFormModal<TBaseModel>
          title={`Create New ${singularName}`}
          modelType={props.modelType}
          modalWidth={props.createEditModalWidth}
          initialValues={props.createInitialValues}
          submitButtonText={`Create ${singularName}`}
          onClose={() => {}}
          onSuccess={() => {}}
          onBeforeCreate={props.onBeforeCreate}
          formProps={{
            id: `create-${props.modelType.name}-form`,
            name: `create-${props.modelType.name}-form`,
            modelType: props.modelType,
            fields: fields.filter((field: ModelField<TBaseModel>): boolean => {
              return !field.doNotShowWhenCreating;
            }),
            steps: props.formSteps || [],
            formType: FormType.Create,
          }}
        />
      );
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      count: async (): Promise<number> => {
        return 0;
      },
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      // The status page's groups: the Group step's picker reads them.
      getList: async (request: {
        modelType: { name: string };
      }): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        type Loaded = { new (): Record<string, unknown> };

        let rows: Array<unknown> = [];

        if (request.modelType.name === "StatusPageGroup") {
          const GroupModel: Loaded = (
            jest.requireActual(
              "../../../Models/DatabaseModels/StatusPageGroup",
            ) as { default: Loaded }
          ).default;

          rows = [
            { _id: WEBSITE_GROUP_ID, name: "Website", order: 1 },
            { _id: REGIONS_GROUP_ID, name: "Regions", order: 2 },
            {
              _id: EU_GROUP_ID,
              name: "EU",
              order: 3,
              parentStatusPageGroupId: new ObjectID(REGIONS_GROUP_ID),
            },
          ].map((group: Record<string, unknown>): unknown => {
            return Object.assign(new GroupModel(), group);
          });
        }

        return { data: rows, count: rows.length, skip: 0, limit: 50 };
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<Permission> => {
        return [Permission.ProjectOwner, Permission.User, Permission.Public];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<Permission> } => {
        return {
          globalPermissions: [
            Permission.ProjectOwner,
            Permission.User,
            Permission.Public,
          ],
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import Route from "../../../Types/API/Route";
import FieldType from "../../../UI/Components/Types/FieldType";
import ModelTableColumns from "../../../UI/Components/ModelTable/Column";
import StatusPageMonitorGroupRule from "../../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import Project from "../../../Models/DatabaseModels/Project";
import ColumnLength from "../../../Types/Database/ColumnLength";
import { listedNames } from "../../UI/Components/FoldedSection/FoldedSectionQueries";
import StatusPageMonitorGroupRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/StatusPages/View/MonitorGroupRules";
import StatusPageMonitorGroupRuleCopy, {
  STATUS_PAGE_MONITOR_GROUP_RULE_NAMES,
  getStatusPageMonitorGroupRuleName,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageMonitorGroupRuleForm";

function dialog(): HTMLElement {
  return screen.getByTestId("modal");
}

// BasicForm opens a stepped form's first step in an effect: let it run.
async function settle(): Promise<void> {
  await act(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
}

async function renderPage(
  mode: MockTable["mode"] = "create",
): Promise<UserEvent> {
  mockTable.mode = mode;

  await act(async (): Promise<void> => {
    render(
      <StatusPageMonitorGroupRulesPage
        pageRoute={
          new Route(
            `/dashboard/${PROJECT_ID}/status-pages/${STATUS_PAGE_ID}/monitor-group-rules`,
          )
        }
        currentProject={Object.assign(new Project(), { _id: PROJECT_ID })}
        hasPaymentMethod={true}
      />,
    );
  });

  await settle();
  await within(dialog()).findByRole("navigation", { name: "Progress" });

  return userEvent.setup({ delay: null });
}

function stepTitles(): Array<string> {
  const progress: HTMLElement = within(dialog()).getByRole("navigation", {
    name: "Progress",
  });

  return within(progress)
    .getAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return (item.textContent || "").trim();
    });
}

async function next(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByTestId("modal-footer-next-button"));
  });
  await settle();
}

async function submit(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));
  });
}

function nameBox(): HTMLInputElement {
  return within(dialog()).getByRole("textbox", {
    name: "Name",
  }) as HTMLInputElement;
}

function moreFields(): HTMLElement {
  return within(dialog()).getByRole("button", { name: "More fields" });
}

function groupPicker(): HTMLElement {
  return within(dialog()).getByRole("combobox", {
    name: /Add Monitor Groups To/,
  });
}

async function pickGroup(user: UserEvent, label: string): Promise<void> {
  await user.click(groupPicker());
  await user.click(await screen.findByRole("option", { name: label }));
}

// "Monitor name contains api": the one condition a status page rule needs.
async function addNameCondition(user: UserEvent): Promise<void> {
  await user.click(
    within(dialog()).getByRole("button", { name: "Add condition" }),
  );
  await user.click(
    within(dialog()).getByRole("combobox", {
      name: "Criteria for condition 1",
    }),
  );
  await user.click(
    within(await screen.findByRole("listbox")).getByText("Monitor Group Name", {
      exact: true,
    }),
  );
  await user.type(within(dialog()).getByTestId("rule-criteria-value-0"), "api");
}

// Through Match, onto Group, with a condition in place.
async function openGroupStep(): Promise<UserEvent> {
  const user: UserEvent = await renderPage();
  await addNameCondition(user);
  await next();
  await within(dialog()).findByRole("textbox", { name: "Name" });
  return user;
}

// What ModelForm handed the API: the model, read by its columns.
function sentModel(): JSONObject {
  return (createOrUpdateMock.mock.calls[0]?.[0] as { model: unknown })
    .model as JSONObject;
}

function idOf(value: unknown): string {
  if (!value) {
    return "";
  }

  if (typeof value === "string") {
    return value;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  return String(record["_id"] || record["id"] || record["value"] || value);
}

beforeEach(() => {
  window.history.replaceState(
    {},
    "",
    `/dashboard/${PROJECT_ID}/status-pages/${STATUS_PAGE_ID}/monitor-group-rules`,
  );
  mockTable.props = null;
  createOrUpdateMock.mockReset().mockImplementation(((data: {
    model: BaseModel;
  }): Promise<unknown> => {
    const saved: BaseModel = data.model;
    saved._id = NEW_ID;
    return Promise.resolve({ data: saved });
  }) as never);
  getItemMock.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a status page monitor group rule's name", () => {
  test("is the group its monitors go into", () => {
    expect(getStatusPageMonitorGroupRuleName(["Website"])).toBe(
      "Add monitor groups to Website",
    );
    // A nested group, named the way its picker names it.
    expect(getStatusPageMonitorGroupRuleName(["Regions › EU"])).toBe(
      "Add monitor groups to Regions › EU",
    );
  });

  test("is the top of the page when no group is picked", () => {
    expect(getStatusPageMonitorGroupRuleName([])).toBe(
      "Add monitor groups to the top of the page",
    );
    expect(getStatusPageMonitorGroupRuleName(["   "])).toBe(
      "Add monitor groups to the top of the page",
    );
  });

  test("always fits the rule's Name column", () => {
    const name: string = getStatusPageMonitorGroupRuleName(["G".repeat(500)]);

    expect(name.length).toBe(ColumnLength.ShortText);
    expect(name.startsWith("Add monitor groups to G")).toBe(true);
  });

  test("is worded once, as whole sentences a language can translate", () => {
    expect(STATUS_PAGE_MONITOR_GROUP_RULE_NAMES).toEqual({
      toGroup: "Add monitor groups to {{group}}",
      toTopOfPage: "Add monitor groups to the top of the page",
    });
  });
});

describe("Status Pages > a page > Monitor Group Rules: the table", () => {
  test("names its rows Monitor Group Rule: Create Monitor Group Rule, not Create Status Page Monitor Group Rule", async () => {
    await renderPage();

    expect(mockTable.props?.singularName).toBe("Monitor Group Rule");
    expect(mockTable.props?.pluralName).toBe("Monitor Group Rules");
    expect(StatusPageMonitorGroupRuleCopy.singularName).toBe(
      "Monitor Group Rule",
    );

    expect(
      within(dialog()).getByText("Create New Monitor Group Rule"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Status Page Monitor Group Rule/)).toBeNull();
  });

  test("leaves its empty list to the table's own words: No monitor group rules yet", async () => {
    await renderPage();

    expect(mockTable.props?.noItemsMessage).toBeUndefined();
  });

  test("draws its Status column as an element, so a phone says Disabled too", async () => {
    await renderPage();

    const statusColumn:
      | ModelTableColumns<StatusPageMonitorGroupRule>
      | undefined = (
      (mockTable.props?.columns || []) as unknown as Array<
        ModelTableColumns<StatusPageMonitorGroupRule>
      >
    ).find((column: ModelTableColumns<StatusPageMonitorGroupRule>): boolean => {
      return column.title === "Status";
    });

    expect(statusColumn).toBeDefined();
    expect(statusColumn!.type).toBe(FieldType.Element);
  });
});

describe("Create Monitor Group Rule", () => {
  test("opens on what the rule matches: no Basic Info, no name, no action yet", async () => {
    await renderPage();

    expect(stepTitles()).toEqual([
      expect.stringContaining("Match"),
      expect.stringContaining("Group"),
    ]);
    expect(within(dialog()).queryByText("Basic Info")).toBeNull();
    expect(within(dialog()).queryByText("Match Criteria")).toBeNull();

    // The conditions builder, waiting for the condition the rule needs.
    expect(
      within(dialog()).getByRole("button", { name: "Add condition" }),
    ).toBeVisible();
    expect(
      within(dialog()).queryByRole("textbox", { name: "Name" }),
    ).toBeNull();
    // Next is plain; the rule is created from the last step only.
    expect(
      within(dialog()).queryByTestId("modal-footer-submit-button"),
    ).toBeNull();
  });

  test("will not walk on without a condition", async () => {
    await renderPage();

    await next();

    expect(
      await within(dialog()).findByText("Add at least one condition."),
    ).toBeInTheDocument();
    expect(
      within(dialog()).queryByRole("textbox", { name: "Name" }),
    ).toBeNull();
  });

  test("then asks where the monitor groups go, with the name filled in for the top of the page and the rest folded", async () => {
    await openGroupStep();

    expect(groupPicker()).toBeVisible();
    expect(
      within(dialog()).getByText(
        "The group the monitor groups it matches go into. Leave it empty to put them at the top of the page.",
      ),
    ).toBeInTheDocument();
    expect(within(dialog()).getByText("Top of page")).toBeInTheDocument();

    expect(nameBox()).toHaveValue("Add monitor groups to the top of the page");
    expect(
      within(dialog()).getByText(
        "Named after where it adds monitor groups until you type a name of your own.",
      ),
    ).toBeInTheDocument();

    // How each monitor is shown, and the description, wait folded.
    expect(moreFields()).toHaveAttribute("aria-expanded", "false");
    expect(listedNames(moreFields())).toEqual([
      "Show Current Resource Status",
      "Show Uptime %",
      "Select Uptime Precision",
      "Show Status History Chart",
      "Description",
    ]);

    // A new rule starts on: the switch is on the Edit form only.
    expect(
      within(dialog()).queryByRole("switch", { name: /Enabled/ }),
    ).toBeNull();
    expect(
      within(dialog()).getByTestId("modal-footer-submit-button"),
    ).toHaveTextContent("Create Monitor Group Rule");
  });

  test("names the rule after the group picked, and follows the next pick", async () => {
    const user: UserEvent = await openGroupStep();

    await pickGroup(user, "Website");
    await waitFor(() => {
      expect(nameBox()).toHaveValue("Add monitor groups to Website");
    });

    // A nested group, by its path.
    await pickGroup(user, "Regions › EU");
    await waitFor(() => {
      expect(nameBox()).toHaveValue("Add monitor groups to Regions › EU");
    });
  });

  test("never writes over a name somebody typed", async () => {
    const user: UserEvent = await openGroupStep();

    fireEvent.change(nameBox(), { target: { value: "Production APIs" } });
    await pickGroup(user, "Website");

    await settle();
    expect(nameBox()).toHaveValue("Production APIs");
  });

  test("creates the rule into the same columns as before: its condition, its group, its name and the rule's display defaults", async () => {
    const user: UserEvent = await openGroupStep();

    await pickGroup(user, "Website");
    await waitFor(() => {
      expect(nameBox()).toHaveValue("Add monitor groups to Website");
    });
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const model: JSONObject = sentModel();

    expect(model["name"]).toBe("Add monitor groups to Website");
    expect(idOf(model["statusPageGroup"])).toBe(WEBSITE_GROUP_ID);
    // The page it was created on.
    expect(idOf(model["statusPageId"])).toBe(STATUS_PAGE_ID);
    expect(idOf(model["projectId"])).toBe(PROJECT_ID);

    // The condition, as the builder stores it.
    expect(
      (model["criteria"] as { filters?: Array<JSONObject> }).filters,
    ).toEqual([
      expect.objectContaining({
        field: "monitorGroupNamePattern",
        value: "api",
      }),
    ]);

    // A rule's monitor groups show their uptime, unless told otherwise.
    expect(model["showCurrentStatus"]).toBe(true);
    expect(model["showUptimePercent"]).toBe(true);
    expect(model["showStatusHistoryChart"]).toBe(true);
    expect(model["description"]).toBeFalsy();
    // Enabled was never asked: the column's own default (on) applies.
    expect(model["isEnabled"]).toBeUndefined();
  });

  test("a rule with no group puts its monitor groups at the top of the page, and says so in its name", async () => {
    await openGroupStep();
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const model: JSONObject = sentModel();

    expect(model["name"]).toBe("Add monitor groups to the top of the page");
    expect(idOf(model["statusPageGroup"])).toBe("");
  });
});
