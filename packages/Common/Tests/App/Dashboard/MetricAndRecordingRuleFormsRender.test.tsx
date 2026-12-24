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
  RenderResult,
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
import React, { FunctionComponent, ReactElement } from "react";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { FormType, ModelField } from "../../../UI/Components/Forms/ModelForm";
import ModelFormModal from "../../../UI/Components/ModelFormModal/ModelFormModal";
import { ComponentProps as ModelTableProps } from "../../../UI/Components/ModelTable/ModelTable";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Metrics > Settings > Pipeline Rules, and the metric and trace Recording
 * Rules pages: their create and edit forms drawn for real - each page's own
 * fields in the ModelFormModal, ModelForm and BasicForm its table opens,
 * with only the table around them, the network and the permissions stubbed.
 *
 * "Metric pipeline rules and recording rules lose their Basic Info steps;
 * All/Any appears only with two filters."
 *
 *   - A pipeline rule walks Match (the name and the filters), then Action.
 *     Match Condition shows only once there are two filters to combine,
 *     and the description, the one service the rule is for and Enabled wait
 *     folded under More fields, at defaults that make the rule work.
 *   - A recording rule is one page: the name with the output metric line
 *     made from it, the definition, and the description and Enabled folded.
 *   - Both recording rule lists sort by name, and nothing makes up an order
 *     for a new rule.
 */

configure({ asyncUtilTimeout: 15000 });

const NEW_ID: string = "55555555-5555-4555-8555-555555555555";
const RULE_ID: string = "66666666-6666-4666-8666-666666666666";
const CHECKOUT_SERVICE_ID: string = "77777777-7777-4777-8777-777777777777";
const BILLING_SERVICE_ID: string = "88888888-8888-4888-8888-888888888888";

interface MockTable {
  mode: "create" | "edit";
  // What the page handed its table, last time it drew it.
  lastProps: ModelTableProps<BaseModel> | null;
}

const mockTable: MockTable = { mode: "create", lastProps: null };

const createOrUpdateMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: <TBaseModel extends BaseModel>(
      props: ModelTableProps<TBaseModel>,
    ): ReactElement => {
      mockTable.lastProps = props as unknown as ModelTableProps<BaseModel>;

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
          onBeforeCreate={props.onBeforeCreate}
          onSuccess={() => {}}
          formProps={{
            id: `create-${props.modelType.name}-form`,
            name: `create-${props.modelType.name}-form`,
            modelType: props.modelType,
            fields: fields.filter((field: ModelField<TBaseModel>): boolean => {
              return !field.doNotShowWhenCreating;
            }),
            steps: props.formSteps || [],
            summary: props.formSummary,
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
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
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

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const ObjectIDClass: any = jest.requireActual(
          "../../../Types/ObjectID",
        ) as any;
        return new ObjectIDClass.default(
          "11111111-1111-4111-8111-111111111111",
        );
      },
    },
  };
});

import MetricPipelineRulesPage, {
  PIPELINE_RULE_DEFAULTS_SUMMARY,
  getPipelineRuleAdvancedSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Metrics/Settings/PipelineRules";
import MetricRecordingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Metrics/Settings/RecordingRules";
import TraceRecordingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Traces/Settings/RecordingRules";
import {
  RECORDING_RULE_DEFAULTS_SUMMARY,
  getRecordingRuleAdvancedSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/RecordingRule/RecordingRuleForm";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import MetricPipelineRuleFilterFormElement, {
  METRIC_FILTER_PATTERN_TYPE_OPTIONS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/PipelineRuleFilter/MetricPipelineRuleFilter";
import MetricPipelineRule from "../../../Models/DatabaseModels/MetricPipelineRule";
import MetricRecordingRule from "../../../Models/DatabaseModels/MetricRecordingRule";
import Service from "../../../Models/DatabaseModels/Service";
import TraceRecordingRule from "../../../Models/DatabaseModels/TraceRecordingRule";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import MetricPipelineRuleFilterCondition, {
  MetricPipelineRuleFilterCheckOn,
  MetricPipelineRuleFilterConditionType,
} from "../../../Types/Metrics/MetricPipelineRuleFilterCondition";
import MetricPipelineRuleType from "../../../Types/Metrics/MetricPipelineRuleType";
import TraceAggregationType from "../../../Types/Trace/TraceAggregationType";
import TraceRecordingRuleDefinition from "../../../Types/Trace/TraceRecordingRuleDefinition";
import {
  listedNames,
  setChips,
} from "../../UI/Components/FoldedSection/FoldedSectionQueries";
import { formStepButton } from "../../Helpers/FormStepButton";

type Page = FunctionComponent<PageComponentProps>;

function dialog(): HTMLElement {
  return screen.getByTestId("modal");
}

// BasicForm opens a stepped form's first step in an effect: let it run.
async function settle(milliseconds: number = 0): Promise<void> {
  await act(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, milliseconds);
    });
  });
}

async function renderPage(
  page: Page,
  mode: MockTable["mode"] = "create",
): Promise<UserEvent> {
  mockTable.mode = mode;
  const PageComponent: Page = page;

  const props: PageComponentProps = {
    pageRoute: new Route("/dashboard/:projectId/metrics/settings"),
  } as unknown as PageComponentProps;

  await act(async (): Promise<void> => {
    render(<PageComponent {...props} />);
  });

  await settle();

  return userEvent.setup({ delay: null });
}

// What ModelForm handed the API: the model, read by its columns.
function sentModel(): JSONObject {
  return (createOrUpdateMock.mock.calls[0]?.[0] as { model: unknown })
    .model as JSONObject;
}

async function pressNext(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByTestId("modal-footer-next-button"));
  });
}

async function submit(): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(within(dialog()).getByTestId("modal-footer-submit-button"));
  });
}

function moreFieldsHeader(): HTMLElement {
  return within(dialog()).getByRole("button", { name: "More fields" });
}

// The sentence the folded header says its defaults do with.
function moreFieldsSummary(): string | null {
  const summary: HTMLElement | null = within(dialog()).queryByTestId(
    "collapsible-section-summary",
  );

  return summary ? summary.textContent : null;
}

function filterConditionGroup(): HTMLElement | null {
  return within(dialog()).queryByRole("radiogroup", {
    name: "Match Condition",
  });
}

// A filter row's value box, in the order the rows are drawn.
function filterValueBoxes(): Array<HTMLElement> {
  return within(dialog()).queryAllByPlaceholderText("http.server.duration");
}

function appliesToAnswer(name: string): HTMLElement {
  return within(dialog()).getByRole("radio", { name: name });
}

/*
 * The divider the filters editor draws after its choice, over Match
 * Condition: the editor's own last child, after "Applies to".
 */
function filtersDivider(): Element | null {
  const choice: HTMLElement = within(dialog()).getByTestId(
    "metric-pipeline-rule-applies-to",
  );
  const last: Element | null = choice.parentElement?.lastElementChild || null;

  return last && last !== choice && last.className.includes("border-b")
    ? last
    : null;
}

async function addFilter(value: string): Promise<void> {
  const before: number = filterValueBoxes().length;

  await act(async (): Promise<void> => {
    if (before === 0) {
      // "Only data points that match filters" opens the first one.
      fireEvent.click(appliesToAnswer("Only data points that match filters"));
    } else {
      fireEvent.click(
        within(dialog()).getByRole("button", { name: "Add Filter" }),
      );
    }
  });

  await waitFor(() => {
    expect(filterValueBoxes()).toHaveLength(before + 1);
  });

  fireEvent.change(filterValueBoxes()[before]!, { target: { value } });

  await waitFor(() => {
    expect(filterValueBoxes()[before]).toHaveValue(value);
  });
}

function services(): Array<Service> {
  return [
    { _id: CHECKOUT_SERVICE_ID, name: "checkout" },
    { _id: BILLING_SERVICE_ID, name: "billing" },
  ].map((row: { _id: string; name: string }): Service => {
    const service: Service = new Service();
    service._id = row._id;
    service.name = row.name;
    return service;
  });
}

beforeEach(() => {
  mockTable.lastProps = null;
  createOrUpdateMock.mockReset().mockImplementation(((data: {
    model: BaseModel;
  }): Promise<unknown> => {
    const saved: BaseModel = data.model;
    saved._id = NEW_ID;
    return Promise.resolve({ data: saved });
  }) as never);
  getItemMock.mockReset();
  getListMock.mockReset().mockImplementation((async (request: {
    modelType?: unknown;
    limit?: number;
  }): Promise<unknown> => {
    if (request.modelType === Service) {
      const rows: Array<Service> = services();
      return { data: rows, count: rows.length, skip: 0, limit: 10 };
    }

    return { data: [], count: 0, skip: 0, limit: 10 };
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.replaceState(window.history.state, "", "/");
});

const PIPELINE_RULE_SINGULAR: string = "Metric Pipeline Rule";

function metricNameFilter(value: string): MetricPipelineRuleFilterCondition {
  return {
    checkOn: MetricPipelineRuleFilterCheckOn.MetricName,
    conditionType: MetricPipelineRuleFilterConditionType.EqualTo,
    value,
  };
}

describe("Metrics > Settings > Pipeline Rules", () => {
  async function openCreateForm(): Promise<UserEvent> {
    const user: UserEvent = await renderPage(MetricPipelineRulesPage);

    expect(
      await screen.findByText(`Create New ${PIPELINE_RULE_SINGULAR}`),
    ).toBeInTheDocument();
    await within(dialog()).findByRole("navigation", { name: "Progress" });

    return user;
  }

  async function nameRule(name: string): Promise<void> {
    fireEvent.change(within(dialog()).getByRole("textbox", { name: "Name" }), {
      target: { value: name },
    });
  }

  async function pickRuleType(ruleType: MetricPipelineRuleType): Promise<void> {
    const card: HTMLElement = await within(dialog()).findByTestId(
      `card-select-option-${ruleType}`,
    );

    await act(async (): Promise<void> => {
      fireEvent.click(card);
    });
  }

  test("walks Match, then Action, with the old Basic Info step gone", async () => {
    await openCreateForm();

    const steps: HTMLElement = within(dialog()).getByRole("navigation", {
      name: "Progress",
    });

    expect(within(steps).getByText("Match")).toBeInTheDocument();
    expect(within(steps).getByText("Action")).toBeInTheDocument();
    expect(within(steps).queryByText("Basic Info")).toBeNull();
  });

  test("asks for the name and the filters on Match, the rest folded under More fields", async () => {
    await openCreateForm();

    expect(
      within(dialog()).getByRole("textbox", { name: "Name" }),
    ).toBeVisible();
    /*
     * What the rule fires on, asked as every rule's conditions are: every
     * data point, where a new rule starts, or only those its filters match.
     * It said "If no filters are added, then this rule will apply to every
     * metric data point." over an Add Filter button.
     */
    const appliesTo: HTMLElement = within(dialog()).getByRole("radiogroup", {
      name: /Applies to/,
    });
    expect(
      within(appliesTo).getByRole("radio", { name: "All data points" }),
    ).toBeChecked();
    expect(
      within(appliesTo).getByRole("radio", {
        name: "Only data points that match filters",
      }),
    ).not.toBeChecked();
    expect(
      within(dialog()).queryByRole("button", { name: "Add Filter" }),
    ).toBeNull();
    expect(
      within(dialog()).queryByText(
        "If no filters are added, then this rule will apply to every metric data point.",
      ),
    ).toBeNull();

    // Folded: listed by name, at defaults the rule works with.
    expect(moreFieldsHeader()).toHaveAttribute("aria-expanded", "false");
    expect(listedNames(dialog())).toEqual([
      "Description",
      "Only for one service",
      "Enabled",
    ]);
    expect(setChips(dialog())).toEqual([]);
    await waitFor(() => {
      expect(moreFieldsSummary()).toBe(PIPELINE_RULE_DEFAULTS_SUMMARY);
    });
    expect(within(dialog()).queryByRole("switch")).toBeNull();

    // The rule's action is the next step's question, created from there.
    expect(within(dialog()).queryByText("Rule Type")).toBeNull();
    expect(
      within(dialog()).queryByTestId("modal-footer-submit-button"),
    ).toBeNull();
    expect(
      within(dialog()).getByTestId("modal-footer-next-button"),
    ).toHaveTextContent("Next");
  });

  test("asks how to combine filters only once there are two of them", async () => {
    await openCreateForm();

    /*
     * None: nothing to combine - and no divider over the folded More
     * fields, which would close off nothing.
     */
    expect(filterConditionGroup()).toBeNull();
    expect(within(dialog()).queryByText("Match Condition")).toBeNull();
    expect(filtersDivider()).toBeNull();

    // One: All and Any would match the same data points.
    await addFilter("http.server.duration");
    expect(filterConditionGroup()).toBeNull();
    expect(filtersDivider()).toBeNull();

    // Two: now it is a choice, starting on All, under a divider.
    await addFilter("http.client.duration");

    const group: HTMLElement = await waitFor((): HTMLElement => {
      const found: HTMLElement | null = filterConditionGroup();
      expect(found).not.toBeNull();
      return found!;
    });
    expect(filtersDivider()).not.toBeNull();
    expect(
      filtersDivider()!.compareDocumentPosition(group) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    expect(within(group).getByRole("radio", { name: "All" })).toBeChecked();
    expect(within(group).getByRole("radio", { name: "Any" })).not.toBeChecked();

    // Under the filters it combines, not above them.
    const lastFilter: HTMLElement = filterValueBoxes()[1]!;
    expect(
      lastFilter.compareDocumentPosition(group) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Back to one: gone again.
    await act(async (): Promise<void> => {
      fireEvent.click(
        within(dialog()).getAllByRole("button", { name: "Delete Filter" })[1]!,
      );
    });

    await waitFor(() => {
      expect(filterConditionGroup()).toBeNull();
    });
    expect(filtersDivider()).toBeNull();
  });

  /*
   * The Match Condition's two answers say what each matches, one line under
   * each. The field used to carry its column's sentence about both ("'All'
   * requires every filter to match (AND). 'Any' requires at least one filter
   * to match (OR).").
   */
  test("says under All and Any what each matches, with no sentence about both above them", async () => {
    await openCreateForm();
    await addFilter("http.server.duration");
    await addFilter("http.client.duration");

    const group: HTMLElement = await waitFor((): HTMLElement => {
      const found: HTMLElement | null = filterConditionGroup();
      expect(found).not.toBeNull();
      return found!;
    });

    const lineOf: (name: string) => string = (name: string): string => {
      const id: string | null = within(group)
        .getByRole("radio", { name: name })
        .getAttribute("aria-describedby");

      return (document.getElementById(id || "")?.textContent || "").trim();
    };

    expect(lineOf("All")).toBe("Every filter must match.");
    expect(lineOf("Any")).toBe("At least one filter must match.");
    expect(
      within(dialog()).queryByText(/requires every filter to match/),
    ).toBeNull();
  });

  /*
   * Add Filter is an outline button (#9116): sized to its words, with no
   * dialog footer's margin (md:ml-3) to take back, so nothing around it
   * pulls it out of line with the filters at any width. It was a NORMAL
   * button, full width under md and 12px in from md up.
   */
  test("Add Filter lines up with the filters at every width", async () => {
    await openCreateForm();
    await addFilter("http.server.duration");

    const button: HTMLElement = within(dialog()).getByTestId(
      "metric-pipeline-rule-add-filter",
    );
    const wrapper: HTMLElement = button.parentElement as HTMLElement;
    const buttonClasses: Array<string> = button.className.split(/\s+/);

    expect(buttonClasses).not.toContain("md:ml-3");
    expect(buttonClasses).not.toContain("w-full");
    expect(wrapper.className).not.toMatch(/-ml-/);
  });

  /*
   * The action's boxes said what they hold in the column's words, written
   * for the API: "For RenameMetric: the existing metric name. For
   * RenameAttribute: the existing attribute key." Each says it plainly now.
   */
  test("names what each action box holds in plain words, never a rule type's enum name", async () => {
    await openCreateForm();
    await nameRule("Rename");
    await pressNext();
    await pickRuleType(MetricPipelineRuleType.RenameMetric);

    expect(
      await within(dialog()).findByText(
        "The current name, exactly as it arrives.",
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog()).getByText("The name to store it under."),
    ).toBeInTheDocument();

    await pickRuleType(MetricPipelineRuleType.AddAttribute);

    expect(
      await within(dialog()).findByText(
        "The attribute to act on, such as deployment.environment.",
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog()).getByText("The value to give it."),
    ).toBeInTheDocument();

    await pickRuleType(MetricPipelineRuleType.RedactAttribute);

    expect(
      await within(dialog()).findByText(
        "What to write in place of the value. Empty writes [REDACTED].",
      ),
    ).toBeInTheDocument();

    expect(dialog().textContent).not.toMatch(
      /For (RenameMetric|RenameAttribute|AddAttribute|RedactAttribute|Sample):/,
    );
  });

  /*
   * A rule renamed every metric of the project: nothing read the name under
   * Rename From, and the box was optional (#20619).
   */
  describe("a Rename Metric rule", () => {
    function renameBox(name: "Rename From" | "Rename To"): HTMLElement {
      return within(dialog()).getByRole("textbox", { name });
    }

    async function askToRename(): Promise<void> {
      await pressNext();
      await pickRuleType(MetricPipelineRuleType.RenameMetric);
      await within(dialog()).findByText(
        "The current name, exactly as it arrives.",
      );
      fireEvent.change(renameBox("Rename To"), {
        target: { value: "http.server.request.duration" },
      });
    }

    test("REGRESSION: is not saved until it says which metric it renames", async () => {
      await openCreateForm();
      await nameRule("Rename the duration");
      await askToRename();
      await submit();

      expect(
        await within(dialog()).findByText("Rename From is required."),
      ).toBeInTheDocument();
      expect(createOrUpdateMock).not.toHaveBeenCalled();

      fireEvent.change(renameBox("Rename From"), {
        target: { value: "http.server.duration" },
      });
      await submit();

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });
      expect(sentModel()["renameFromKey"]).toBe("http.server.duration");
      expect(sentModel()["renameToKey"]).toBe("http.server.request.duration");
    });

    test("needs no Rename From when a filter names the metric", async () => {
      await openCreateForm();
      await nameRule("Rename the duration");
      await addFilter("http.server.duration");
      await askToRename();
      await submit();

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });
      expect(sentModel()["renameFromKey"] || undefined).toBeUndefined();
      expect(sentModel()["renameToKey"]).toBe("http.server.request.duration");
    });

    test("is not saved without a new name", async () => {
      await openCreateForm();
      await nameRule("Rename the duration");
      await askToRename();
      fireEvent.change(renameBox("Rename From"), {
        target: { value: "http.server.duration" },
      });
      fireEvent.change(renameBox("Rename To"), { target: { value: "" } });
      await submit();

      expect(
        await within(dialog()).findByText("Rename To is required."),
      ).toBeInTheDocument();
      expect(createOrUpdateMock).not.toHaveBeenCalled();
    });
  });

  /*
   * A rule that redacts, removes, renames or adds an attribute was saved
   * without the attribute, and then did nothing (#20634).
   */
  test.each([
    [MetricPipelineRuleType.RedactAttribute, "Attribute Key"],
    [MetricPipelineRuleType.RemoveAttribute, "Attribute Key"],
    [MetricPipelineRuleType.AddAttribute, "Attribute Key"],
    [MetricPipelineRuleType.RenameAttribute, "Rename From"],
  ])(
    "a %s rule is not saved until %s is filled in",
    async (ruleType: MetricPipelineRuleType, needed: string) => {
      await openCreateForm();
      await nameRule("Hide the user");
      await pressNext();
      await pickRuleType(ruleType);
      await within(dialog()).findByText(needed);
      await submit();

      expect(
        await within(dialog()).findByText(`${needed} is required.`),
      ).toBeInTheDocument();
      expect(createOrUpdateMock).not.toHaveBeenCalled();
    },
  );

  test("a Sample rule starts at 100, and is not saved without a percentage", async () => {
    await openCreateForm();
    await nameRule("Keep one in ten");
    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Sample);

    const share: HTMLElement = await within(dialog()).findByRole("spinbutton", {
      name: /^Sample Percentage/,
    });
    // What the column starts at.
    expect(share).toHaveValue(100);
    fireEvent.change(share, { target: { value: "" } });
    await submit();

    expect(
      await within(dialog()).findByText(
        "Sample Percentage (% to keep) is required.",
      ),
    ).toBeInTheDocument();
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  test("the list says of a rule that does nothing what it lacks", async () => {
    await openCreateForm();

    const column: ModelTableProps<BaseModel>["columns"][number] =
      mockTable.lastProps!.columns.find(
        (each: ModelTableProps<BaseModel>["columns"][number]): boolean => {
          return each.title === "Rule Type";
        },
      )!;
    // The list reads what the sentence is worked out from.
    expect(column.field).toEqual({
      ruleType: true,
      renameFromKey: true,
      renameToKey: true,
      addAttributeKey: true,
      samplePercentage: true,
      filters: true,
    });

    const lackOf: (saved: Partial<MetricPipelineRule>) => string | null = (
      saved: Partial<MetricPipelineRule>,
    ): string | null => {
      const cell: RenderResult = render(
        column.getElement!(Object.assign(new MetricPipelineRule(), saved)),
      );
      const words: string | null =
        cell.container.querySelector(".text-amber-700")?.textContent ?? null;
      cell.unmount();
      return words;
    };

    const type: typeof MetricPipelineRuleType = MetricPipelineRuleType;
    const noName: string =
      "Renames nothing until you enter the metric's current name.";
    const noKey: string =
      "Changes nothing until you enter the attribute's key.";
    const noShare: string =
      "Keeps every data point until you enter a percentage.";
    const old: string = "http.server.duration";

    const rules: Array<[Partial<MetricPipelineRule>, string | null]> = [
      [{ ruleType: type.RenameMetric }, noName],
      [
        { ruleType: type.RenameMetric, renameFromKey: " ", filters: [] },
        noName,
      ],
      [{ ruleType: type.RenameMetric, renameFromKey: old }, null],
      [{ ruleType: type.RenameMetric, filters: [metricNameFilter(old)] }, null],
      [{ ruleType: type.RedactAttribute }, noKey],
      [{ ruleType: type.RemoveAttribute, addAttributeKey: "" }, noKey],
      [{ ruleType: type.AddAttribute, addAttributeKey: "tier" }, null],
      [{ ruleType: type.RenameAttribute, renameFromKey: "env" }, noKey],
      [
        {
          ruleType: type.RenameAttribute,
          renameFromKey: "env",
          renameToKey: "stage",
        },
        null,
      ],
      [{ ruleType: type.Sample }, noShare],
      [{ ruleType: type.Sample, samplePercentage: 0 }, null],
      [{ ruleType: type.Drop }, null],
    ];
    for (const [saved, lacks] of rules) {
      expect([saved, lackOf(saved)]).toEqual([saved, lacks]);
    }
  });

  test("creates a rule from Action, on, for every service, combining with All", async () => {
    await openCreateForm();
    await nameRule("Drop debug metrics");
    await addFilter("debug.metric");

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);

    expect(
      within(dialog()).getByTestId("modal-footer-submit-button"),
    ).toHaveTextContent(`Create ${PIPELINE_RULE_SINGULAR}`);

    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const model: JSONObject = sentModel();
    expect(model["name"]).toBe("Drop debug metrics");
    expect(model["ruleType"]).toBe(MetricPipelineRuleType.Drop);
    // Never asked with one filter: saved at the column's default.
    expect(model["filterCondition"]).toBe(FilterCondition.All);
    expect(model["isEnabled"]).toBe(true);
    expect(model["service"] || undefined).toBeUndefined();
    expect(
      (model["filters"] as unknown as Array<MetricPipelineRuleFilterCondition>)
        .length,
    ).toBe(1);
    const [filter] = model[
      "filters"
    ] as unknown as Array<MetricPipelineRuleFilterCondition>;
    expect({
      checkOn: filter?.checkOn,
      conditionType: filter?.conditionType,
      value: filter?.value,
    }).toEqual(metricNameFilter("debug.metric"));
  });

  test("creates a rule that matches any of its filters, once two ask for it", async () => {
    const user: UserEvent = await openCreateForm();
    await nameRule("Drop health checks");
    await addFilter("healthcheck.count");
    await addFilter("readiness.count");

    const group: HTMLElement = await waitFor((): HTMLElement => {
      const found: HTMLElement | null = filterConditionGroup();
      expect(found).not.toBeNull();
      return found!;
    });

    await user.click(within(group).getByRole("radio", { name: "Any" }));

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const model: JSONObject = sentModel();
    expect(model["filterCondition"]).toBe(FilterCondition.Any);
    expect(
      (
        model["filters"] as unknown as Array<MetricPipelineRuleFilterCondition>
      ).map((filter: MetricPipelineRuleFilterCondition) => {
        return filter.value;
      }),
    ).toEqual(["healthcheck.count", "readiness.count"]);
  });

  /*
   * The filter rows were keyed by their place: removing the first of two
   * left it on screen, holding the removed filter, while the form held the
   * other one - and the next edit to that row overwrote the one kept.
   */
  test("REGRESSION: removing the first of two filters keeps the second, on screen and in the rule", async () => {
    await openCreateForm();
    await nameRule("Drop one metric");
    await addFilter("first.metric");
    await addFilter("second.metric");

    await act(async (): Promise<void> => {
      fireEvent.click(
        within(dialog()).getAllByRole("button", { name: "Delete Filter" })[0]!,
      );
    });

    await waitFor(() => {
      expect(filterValueBoxes()).toHaveLength(1);
    });
    expect(filterValueBoxes()[0]).toHaveValue("second.metric");

    // An edit to the row that is left changes that filter.
    fireEvent.change(filterValueBoxes()[0]!, {
      target: { value: "second.metric.renamed" },
    });

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    expect(
      (
        sentModel()[
          "filters"
        ] as unknown as Array<MetricPipelineRuleFilterCondition>
      ).map((filter: MetricPipelineRuleFilterCondition) => {
        return filter.value;
      }),
    ).toEqual(["second.metric.renamed"]);
  });

  /*
   * The filters editor sits on the first step now. It reported the filters
   * it was handed as soon as it was drawn, and BasicForm took a value
   * reported before it had filled in its defaults for the user's own edit
   * and filled in none: a rule created as the form opened was saved with no
   * Filter Condition, and switched off although its switch showed on. Both
   * ends are fixed - the editor reports only changes, and BasicForm fills
   * in the defaults of the fields still empty - and either alone passes.
   */
  test("REGRESSION: a rule created as the form opened is saved on, combining with All, matching everything", async () => {
    await openCreateForm();
    await nameRule("Drop everything for now");

    // The switch says on before anyone touches it...
    await act(async (): Promise<void> => {
      fireEvent.click(moreFieldsHeader());
    });
    expect(
      within(dialog()).getByRole("switch", { name: "Enabled" }),
    ).toBeChecked();

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    // ...and so does the rule it saves.
    const model: JSONObject = sentModel();
    expect(model["isEnabled"]).toBe(true);
    expect(model["filterCondition"]).toBe(FilterCondition.All);
    // No filters: an empty list, which matches every data point.
    expect(model["filters"]).toEqual([]);
  });

  test("'Only data points that match filters' opens one filter; 'All data points' again saves none", async () => {
    await openCreateForm();
    await nameRule("Drop for now");

    await act(async (): Promise<void> => {
      fireEvent.click(appliesToAnswer("Only data points that match filters"));
    });
    await waitFor(() => {
      expect(filterValueBoxes()).toHaveLength(1);
    });
    expect(
      within(dialog()).getByRole("button", { name: "Add Filter" }),
    ).toBeVisible();

    fireEvent.change(filterValueBoxes()[0]!, {
      target: { value: "kept.aside" },
    });

    await act(async (): Promise<void> => {
      fireEvent.click(appliesToAnswer("All data points"));
    });
    await waitFor(() => {
      expect(filterValueBoxes()).toHaveLength(0);
    });

    // Picked again, the filter set aside comes back as it was.
    await act(async (): Promise<void> => {
      fireEvent.click(appliesToAnswer("Only data points that match filters"));
    });
    await waitFor(() => {
      expect(filterValueBoxes()).toHaveLength(1);
    });
    expect(filterValueBoxes()[0]).toHaveValue("kept.aside");

    await act(async (): Promise<void> => {
      fireEvent.click(appliesToAnswer("All data points"));
    });

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    // No filters: an empty list, which matches every data point.
    expect(sentModel()["filters"]).toEqual([]);
  });

  test("will not go on from Match without a name", async () => {
    await openCreateForm();

    await pressNext();

    expect(
      await within(dialog()).findByText(/Name is required/i),
    ).toBeInTheDocument();
    expect(within(dialog()).queryByText("Rule Type")).toBeNull();
  });

  test("scopes a rule to one service from More fields, and says so on the header", async () => {
    await openCreateForm();
    await nameRule("Drop checkout noise");

    await act(async (): Promise<void> => {
      fireEvent.click(moreFieldsHeader());
    });

    const picker: HTMLElement = await within(dialog()).findByRole("combobox", {
      name: /^Only for one service/,
    });
    expect(
      within(dialog()).getByText(
        "Leave empty for a rule that applies to every service. Rules for one service run before the project-wide ones.",
      ),
    ).toBeVisible();
    expect(
      within(dialog()).getByRole("switch", { name: "Enabled" }),
    ).toBeChecked();

    await act(async (): Promise<void> => {
      fireEvent.focus(picker);
    });
    await settle(30);

    const menu: HTMLElement = screen.getByTestId("entity-dropdown-menu");

    await act(async (): Promise<void> => {
      fireEvent.click(within(menu).getByRole("option", { name: "checkout" }));
    });

    // Folded again, the header names the service instead of the defaults.
    await act(async (): Promise<void> => {
      fireEvent.click(moreFieldsHeader());
    });

    await waitFor(() => {
      expect(setChips(dialog())).toEqual(["Only for one service: checkout"]);
    });
    expect(moreFieldsSummary()).toBeNull();

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const service: BaseModel | undefined = sentModel()["service"] as
      | BaseModel
      | undefined;
    expect(service?._id?.toString()).toBe(CHECKOUT_SERVICE_ID);
  });

  test("stages a rule switched off from More fields", async () => {
    const user: UserEvent = await openCreateForm();
    await nameRule("Staged drop");

    await user.click(moreFieldsHeader());
    await user.click(within(dialog()).getByRole("switch", { name: "Enabled" }));
    await user.click(moreFieldsHeader());

    await waitFor(() => {
      expect(setChips(dialog())).toEqual(["Enabled: Off"]);
    });
    expect(moreFieldsSummary()).toBeNull();

    await pressNext();
    await pickRuleType(MetricPipelineRuleType.Drop);
    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });
    expect(sentModel()["isEnabled"]).toBe(false);
  });

  test("keeps the drag order of the list, which is the order rules run in", async () => {
    await openCreateForm();

    expect(mockTable.lastProps?.sortBy).toBe("sortOrder");
    expect(mockTable.lastProps?.enableDragAndDrop).toBe(true);
    expect(mockTable.lastProps?.dragDropIndexField).toBe("sortOrder");
  });

  describe("edited", () => {
    function storedRule(data: Record<string, unknown>): BaseModel {
      return Object.assign(new MetricPipelineRule(), {
        _id: RULE_ID,
        name: "Noisy metrics",
        ruleType: MetricPipelineRuleType.Drop,
        filterCondition: FilterCondition.All,
        filters: [metricNameFilter("noisy.metric")],
        isEnabled: true,
        ...data,
      });
    }

    async function openEditForm(rule: BaseModel): Promise<void> {
      getItemMock.mockImplementation((() => {
        return Promise.resolve(rule);
      }) as never);

      await renderPage(MetricPipelineRulesPage, "edit");

      await within(dialog()).findByDisplayValue("Noisy metrics");
      await settle();
    }

    test("opens on Match with the stored filters, and no Match Condition for one of them", async () => {
      await openEditForm(storedRule({}));

      await waitFor(() => {
        expect(filterValueBoxes()).toHaveLength(1);
      });
      expect(filterValueBoxes()[0]).toHaveValue("noisy.metric");
      expect(filterConditionGroup()).toBeNull();

      // At its defaults: folded, nothing set.
      expect(moreFieldsHeader()).toHaveAttribute("aria-expanded", "false");
      expect(setChips(dialog())).toEqual([]);
    });

    test("shows the stored Any for a rule with two filters", async () => {
      await openEditForm(
        storedRule({
          filterCondition: FilterCondition.Any,
          filters: [
            metricNameFilter("first.metric"),
            metricNameFilter("second.metric"),
          ],
        }),
      );

      const group: HTMLElement = await waitFor((): HTMLElement => {
        const found: HTMLElement | null = filterConditionGroup();
        expect(found).not.toBeNull();
        return found!;
      });

      expect(within(group).getByRole("radio", { name: "Any" })).toBeChecked();
    });

    test("says on the folded header that a stored rule is switched off", async () => {
      await openEditForm(storedRule({ isEnabled: false }));

      await waitFor(() => {
        expect(setChips(dialog())).toEqual(["Enabled: Off"]);
      });
      expect(moreFieldsSummary()).toBeNull();
    });

    test("names the service a stored rule is for, and saves the rule as it was", async () => {
      const checkout: Service = new Service();
      checkout._id = CHECKOUT_SERVICE_ID;
      checkout.name = "checkout";

      await openEditForm(
        storedRule({
          service: checkout,
          serviceId: new ObjectID(CHECKOUT_SERVICE_ID),
          filterCondition: FilterCondition.Any,
          filters: [
            metricNameFilter("first.metric"),
            metricNameFilter("second.metric"),
          ],
        }),
      );

      await waitFor(() => {
        expect(setChips(dialog())).toEqual(["Only for one service: checkout"]);
      });

      // To Action from the step list, and save without changing anything.
      const steps: HTMLElement = within(dialog()).getByRole("navigation", {
        name: "Progress",
      });
      const stepItems: Array<HTMLElement> =
        within(steps).getAllByRole("listitem");

      await act(async (): Promise<void> => {
        fireEvent.click(formStepButton(stepItems[stepItems.length - 1]!));
      });
      await within(dialog()).findByTestId(
        `card-select-option-${MetricPipelineRuleType.Drop}`,
      );
      await submit();

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });

      const model: JSONObject = sentModel();
      expect(model["filterCondition"]).toBe(FilterCondition.Any);
      expect(
        (
          model[
            "filters"
          ] as unknown as Array<MetricPipelineRuleFilterCondition>
        ).map((filter: MetricPipelineRuleFilterCondition) => {
          return filter.value;
        }),
      ).toEqual(["first.metric", "second.metric"]);
      expect((model["service"] as BaseModel | undefined)?._id?.toString()).toBe(
        CHECKOUT_SERVICE_ID,
      );
      expect(model["isEnabled"]).toBe(true);
    });
  });
});

interface RecordingRulePage {
  label: string;
  page: Page;
  singularName: string;
  existing: () => BaseModel;
  // What the definition needs before it can be saved, if anything.
  completeDefinition: () => Promise<void>;
}

const RECORDING_RULE_PAGES: Array<RecordingRulePage> = [
  {
    label: "Metrics > Settings > Recording Rules",
    page: MetricRecordingRulesPage,
    singularName: "Metric Recording Rule",
    existing: (): BaseModel => {
      return new MetricRecordingRule();
    },
    // Source A's metric: the only thing an empty definition lacks.
    completeDefinition: async (): Promise<void> => {
      fireEvent.change(
        within(dialog()).getByPlaceholderText("e.g. http.server.errors"),
        { target: { value: "http.server.errors" } },
      );
    },
  },
  {
    label: "Traces > Settings > Recording Rules",
    page: TraceRecordingRulesPage,
    singularName: "Trace Recording Rule",
    existing: (): BaseModel => {
      return new TraceRecordingRule();
    },
    // An empty trace definition counts every span: complete as it is.
    completeDefinition: async (): Promise<void> => {},
  },
];

describe.each(RECORDING_RULE_PAGES)("$label", (entry: RecordingRulePage) => {
  async function openCreateForm(): Promise<UserEvent> {
    const user: UserEvent = await renderPage(entry.page);

    expect(
      await screen.findByText(`Create New ${entry.singularName}`),
    ).toBeInTheDocument();
    await settle();

    return user;
  }

  test("is one page: the name, its output metric line and the definition", async () => {
    await openCreateForm();

    // No step list, no Next: the one button creates.
    expect(
      within(dialog()).queryByRole("navigation", { name: "Progress" }),
    ).toBeNull();
    expect(
      within(dialog()).queryByTestId("modal-footer-next-button"),
    ).toBeNull();
    expect(
      within(dialog()).getByTestId("modal-footer-submit-button"),
    ).toHaveTextContent(`Create ${entry.singularName}`);
    expect(within(dialog()).queryByText("Basic Info")).toBeNull();

    const name: HTMLElement = within(dialog()).getByRole("textbox", {
      name: "Name",
    });
    const outputMetricLine: HTMLElement = within(dialog()).getByTestId(
      "generated-key-field",
    );
    const definition: HTMLElement = within(dialog()).getByText("Definition");

    // The name, the line made from it right under it, then the definition.
    expect(
      name.compareDocumentPosition(outputMetricLine) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      outputMetricLine.compareDocumentPosition(definition) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(within(dialog()).getByText("Expression")).toBeVisible();
  });

  test("folds the description and Enabled under More fields, saying what the rule will do", async () => {
    await openCreateForm();

    expect(moreFieldsHeader()).toHaveAttribute("aria-expanded", "false");
    expect(listedNames(dialog())).toEqual(["Description", "Enabled"]);
    expect(setChips(dialog())).toEqual([]);
    await waitFor(() => {
      expect(moreFieldsSummary()).toBe(RECORDING_RULE_DEFAULTS_SUMMARY);
    });
    expect(within(dialog()).queryByRole("switch")).toBeNull();
  });

  test("creates a rule on, from the one page, leaving the output metric name and the order to the server", async () => {
    await openCreateForm();

    fireEvent.change(within(dialog()).getByRole("textbox", { name: "Name" }), {
      target: { value: "Checkout error rate" },
    });
    await entry.completeDefinition();

    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const model: JSONObject = sentModel();
    expect(model["name"]).toBe("Checkout error rate");
    expect(model["isEnabled"]).toBe(true);
    expect(model["outputMetricName"] || undefined).toBeUndefined();
    // No made-up evaluation order: the column's default is kept.
    expect(model["sortOrder"]).toBeUndefined();
    expect(model["definition"]).toBeTruthy();
  });

  test("stages a rule switched off, saying so on the folded header", async () => {
    const user: UserEvent = await openCreateForm();

    fireEvent.change(within(dialog()).getByRole("textbox", { name: "Name" }), {
      target: { value: "Paused rule" },
    });
    await entry.completeDefinition();

    await user.click(moreFieldsHeader());
    await user.click(within(dialog()).getByRole("switch", { name: "Enabled" }));
    await user.click(moreFieldsHeader());

    await waitFor(() => {
      expect(setChips(dialog())).toEqual(["Enabled: Off"]);
    });
    expect(moreFieldsSummary()).toBeNull();

    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });
    expect(sentModel()["isEnabled"]).toBe(false);
  });

  test("will not create a rule without a name", async () => {
    await openCreateForm();
    await entry.completeDefinition();

    await submit();

    expect(
      await within(dialog()).findByText(/Name is required/i),
    ).toBeInTheDocument();
    expect(createOrUpdateMock).not.toHaveBeenCalled();
  });

  /*
   * Every enabled rule is evaluated each minute on its own: the stored
   * sortOrder is read by nothing, so the list is in name order.
   */
  test("lists rules by name, with no drag order to keep", async () => {
    await openCreateForm();

    expect(mockTable.lastProps?.sortBy).toBe("name");
    expect(mockTable.lastProps?.sortOrder).toBe(SortOrder.Ascending);
    expect(mockTable.lastProps?.enableDragAndDrop).toBeFalsy();
    expect(mockTable.lastProps?.onBeforeCreate).toBeUndefined();
  });

  describe("edited", () => {
    test("keeps the output metric name an ordinary field under the name, and Enabled folded", async () => {
      getItemMock.mockImplementation((() => {
        return Promise.resolve(
          Object.assign(entry.existing(), {
            _id: RULE_ID,
            name: "Checkout error rate",
            outputMetricName: "checkout_error_rate",
            isEnabled: false,
          }),
        );
      }) as never);

      await renderPage(entry.page, "edit");

      const outputMetricName: HTMLElement = await within(dialog()).findByRole(
        "textbox",
        { name: /^Output Metric Name/ },
      );
      expect(outputMetricName).toHaveValue("checkout_error_rate");
      expect(
        within(dialog()).queryByRole("navigation", { name: "Progress" }),
      ).toBeNull();
      expect(
        within(dialog())
          .getByRole("textbox", { name: "Name" })
          .compareDocumentPosition(outputMetricName) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();

      await waitFor(() => {
        expect(setChips(dialog())).toEqual(["Enabled: Off"]);
      });
      expect(moreFieldsHeader()).toHaveAttribute("aria-expanded", "false");
    });
  });
});

describe("Traces > Settings > Recording Rules, opened from Create metric", () => {
  test("creates the rule the analytics view prefilled, from the one page", async () => {
    const definition: TraceRecordingRuleDefinition = {
      sources: [
        {
          alias: "A",
          aggregationType: TraceAggregationType.ErrorCount,
          spanNameRegex: "^checkout",
        },
      ],
      expression: "A",
      groupByAttribute: "service.name",
    };

    window.history.replaceState(
      window.history.state,
      "",
      `/dashboard/traces/settings/recording-rules?prefill=${encodeURIComponent(
        JSON.stringify(definition),
      )}`,
    );

    await renderPage(TraceRecordingRulesPage);

    expect(
      await screen.findByText("Create New Trace Recording Rule"),
    ).toBeInTheDocument();
    expect(mockTable.lastProps?.showCreateForm).toBe(true);

    // The definition arrived filled in: the name is all that is asked.
    fireEvent.change(within(dialog()).getByRole("textbox", { name: "Name" }), {
      target: { value: "Checkout errors" },
    });

    await submit();

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    const model: JSONObject = sentModel();
    expect(model["name"]).toBe("Checkout errors");
    expect(model["definition"]).toMatchObject({
      expression: "A",
      groupByAttribute: "service.name",
      sources: [
        {
          alias: "A",
          aggregationType: TraceAggregationType.ErrorCount,
          spanNameRegex: "^checkout",
        },
      ],
    });
    expect(model["sortOrder"]).toBeUndefined();
  });
});

describe("what the folded More fields header says while left alone", () => {
  test("a pipeline rule: every service, on - until one of them is set", () => {
    expect(getPipelineRuleAdvancedSummary({})).toEqual([
      PIPELINE_RULE_DEFAULTS_SUMMARY,
    ]);
    expect(
      getPipelineRuleAdvancedSummary({ isEnabled: true, description: "  " }),
    ).toEqual([PIPELINE_RULE_DEFAULTS_SUMMARY]);
    expect(
      getPipelineRuleAdvancedSummary({ description: "Why it drops" }),
    ).toBeUndefined();
    expect(
      getPipelineRuleAdvancedSummary({ isEnabled: false }),
    ).toBeUndefined();
    expect(
      getPipelineRuleAdvancedSummary({
        service: CHECKOUT_SERVICE_ID,
      } as never),
    ).toBeUndefined();
    // A pick held as the option it was picked as.
    expect(
      getPipelineRuleAdvancedSummary({
        service: { label: "checkout", value: CHECKOUT_SERVICE_ID },
      } as never),
    ).toBeUndefined();
    expect(getPipelineRuleAdvancedSummary({ service: "" } as never)).toEqual([
      PIPELINE_RULE_DEFAULTS_SUMMARY,
    ]);
  });

  test("a recording rule: on, writing every minute - until one of them is set", () => {
    expect(getRecordingRuleAdvancedSummary({})).toEqual([
      RECORDING_RULE_DEFAULTS_SUMMARY,
    ]);
    expect(getRecordingRuleAdvancedSummary({ isEnabled: true })).toEqual([
      RECORDING_RULE_DEFAULTS_SUMMARY,
    ]);
    expect(
      getRecordingRuleAdvancedSummary({ description: "Error rate" }),
    ).toBeUndefined();
    expect(
      getRecordingRuleAdvancedSummary({ isEnabled: false }),
    ).toBeUndefined();
  });

  test("both summaries read right on Create and on Edit alike", () => {
    // Said of a save, so they hold for a rule being created or changed.
    expect(PIPELINE_RULE_DEFAULTS_SUMMARY).toContain("being saved");
    expect(RECORDING_RULE_DEFAULTS_SUMMARY).toContain("being saved");
    expect(PIPELINE_RULE_DEFAULTS_SUMMARY).not.toContain("created");
    expect(RECORDING_RULE_DEFAULTS_SUMMARY).not.toContain("created");
  });
});

/*
 * #10934: a filter that matches a built-in Pattern Type - what Scrub It's
 * metric rule for an IP address, an email address or a card number
 * matches - shows its pattern type, picked from the five the scrub rule
 * forms name, never a value typed by hand; and a person can pick it.
 */
describe("a pipeline rule's Matches Pattern Type filter", () => {
  function comboboxes(): Array<HTMLElement> {
    return screen.getAllByRole("combobox");
  }

  function optionsOf(combobox: HTMLElement): Array<string> {
    fireEvent.keyDown(combobox, { key: "ArrowDown", code: 40, keyCode: 40 });

    return screen
      .queryAllByRole("option")
      .map((option: HTMLElement): string => {
        return option.textContent || "";
      });
  }

  test("shows the pattern type Scrub It's rule matches, and no value box", async () => {
    await act(async (): Promise<void> => {
      render(
        <MetricPipelineRuleFilterFormElement
          initialValue={{
            checkOn: MetricPipelineRuleFilterCheckOn.Attribute,
            attributeKey: "peer",
            conditionType:
              MetricPipelineRuleFilterConditionType.MatchesPatternType,
            value: "ipAddress",
          }}
        />,
      );
    });

    expect(screen.getByText("Pattern Type")).toBeInTheDocument();
    expect(screen.getByText("IP Address")).toBeInTheDocument();
    expect(screen.getByText("Matches Pattern Type")).toBeInTheDocument();
    expect(screen.queryByText("Value")).toBeNull();
    expect(screen.queryByPlaceholderText("GET")).toBeNull();
  });

  test("offers the condition, then the five pattern types, and hands on the one picked", async () => {
    const changes: Array<MetricPipelineRuleFilterCondition> = [];

    await act(async (): Promise<void> => {
      render(
        <MetricPipelineRuleFilterFormElement
          initialValue={{
            checkOn: MetricPipelineRuleFilterCheckOn.Attribute,
            attributeKey: "peer",
            conditionType: undefined,
          }}
          onChange={(value: MetricPipelineRuleFilterCondition): void => {
            changes.push(value);
          }}
        />,
      );
    });

    const conditions: Array<string> = optionsOf(comboboxes()[1]!);

    expect(conditions).toContain("Matches Pattern Type");
    expect(conditions).toContain("Matches Regex");

    await act(async (): Promise<void> => {
      fireEvent.click(
        screen.getByRole("option", { name: "Matches Pattern Type" }),
      );
    });

    expect(screen.getByText("Pattern Type")).toBeInTheDocument();
    expect(optionsOf(comboboxes()[2]!)).toEqual(
      METRIC_FILTER_PATTERN_TYPE_OPTIONS.map((option: { label: string }) => {
        return option.label;
      }),
    );

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("option", { name: "Email Address" }));
    });

    expect(changes[changes.length - 1]).toEqual({
      checkOn: MetricPipelineRuleFilterCheckOn.Attribute,
      attributeKey: "peer",
      conditionType: MetricPipelineRuleFilterConditionType.MatchesPatternType,
      value: "email",
    });
  });

  test("a regex filter still takes a value typed by hand, and no pattern type", async () => {
    await act(async (): Promise<void> => {
      render(
        <MetricPipelineRuleFilterFormElement
          initialValue={{
            checkOn: MetricPipelineRuleFilterCheckOn.Attribute,
            attributeKey: "peer",
            conditionType: MetricPipelineRuleFilterConditionType.MatchesRegex,
            value: "^GET$",
          }}
        />,
      );
    });

    expect(screen.getByText("Value")).toBeInTheDocument();
    expect(screen.getByDisplayValue("^GET$")).toBeInTheDocument();
    expect(screen.queryByText("Pattern Type")).toBeNull();
  });
});
