/*
 * Create One Incident's Incident Template setting, as the workflow builder
 * reads it.
 *
 * A step that declares an incident from a template names the template under
 * its own setting, picked from the project's templates; with one picked, its
 * JSON Object only holds what should differ from the template, and may be
 * left empty. The workflow's checks, the settings form and the list the
 * setting offers all agree on that.
 */

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: jest.fn(),
    },
  };
});

import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import IncidentTemplate from "../../../../Models/DatabaseModels/IncidentTemplate";
import Label from "../../../../Models/DatabaseModels/Label";
import Runbook from "../../../../Models/DatabaseModels/Runbook";
import Workflow from "../../../../Models/DatabaseModels/Workflow";
import {
  LintGraphNode,
  WorkflowLintIssue,
  WorkflowLintResult,
  WorkflowLintRule,
  lintWorkflowGraph,
} from "../../../../UI/Components/Workflow/GraphLint";
import {
  getRecordChoiceDropdownModal,
  getRecordChoiceSource,
  getRecordChoiceTypes,
  getRecordChoiceTypesReadWhole,
  loadRecordChoices,
  RecordChoiceDropdownModal,
  RecordChoiceSource,
} from "../../../../UI/Components/Workflow/RecordChoices";
import { ENTITY_DROPDOWN_NOT_FOUND_LABEL } from "../../../../UI/Components/EntityDropdown/EntityDropdownNotFound";
import NotEqual from "../../../../Types/BaseDatabase/NotEqual";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import ComponentMetadata, {
  Argument,
  ComponentInputType,
  NodeType,
  isArgumentRequired,
} from "../../../../Types/Workflow/Component";
import ComponentID from "../../../../Types/Workflow/ComponentID";
import Components from "../../../../Types/Workflow/Components";
import BaseModelComponents from "../../../../Types/Workflow/Components/BaseModel";
import { INCIDENT_TEMPLATE_ARGUMENT_ID } from "../../../../Types/Workflow/CreateFromTemplate";
import { AFFECTED_RESOURCES_ARGUMENT_ID } from "../../../../Types/Workflow/AffectedResourcesSetting";
import {
  OWNER_TEAMS_ARGUMENT_ID,
  OWNER_USERS_ARGUMENT_ID,
} from "../../../../Types/Workflow/OwnersOnCreateSetting";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";

const TEMPLATE_ID: string = "7c000000-0000-4000-8000-0000000000a1";
const WORKFLOW_ID: string = "7c000000-0000-4000-8000-0000000000f1";

const CREATE_ONE_INCIDENT: ComponentMetadata =
  BaseModelComponents.getComponents(new Incident()).find(
    (component: ComponentMetadata): boolean => {
      return component.id === "incident-create-one";
    },
  )!;

const CREATE_ONE_LABEL: ComponentMetadata = BaseModelComponents.getComponents(
  new Label(),
).find((component: ComponentMetadata): boolean => {
  return component.id === "label-create-one";
})!;

const MANUAL: ComponentMetadata = Components.find(
  (component: ComponentMetadata): boolean => {
    return component.id === ComponentID.Manual;
  },
)!;

function argumentOf(metadata: ComponentMetadata, id: string): Argument {
  return metadata.arguments.find((argument: Argument): boolean => {
    return argument.id === id;
  })!;
}

const JSON_OBJECT: Argument = argumentOf(CREATE_ONE_INCIDENT, "json");

type GetListMock = Mock<(args: JSONObject) => Promise<JSONObject>>;

const getList: GetListMock = ModelAPI.getList as unknown as GetListMock;

afterEach(() => {
  getList.mockReset();
});

describe("Create One Incident's settings", () => {
  test("the Incident Template comes first, a choice from the project's templates, never required", () => {
    expect(
      CREATE_ONE_INCIDENT.arguments.map((argument: Argument): string => {
        return argument.id;
      }),
      /*
       * Affected Resources (issue #5341) after JSON Object: the hosts and
       * devices the incident is about, by name. Then its owners from the
       * start (#8198).
       */
    ).toEqual([
      INCIDENT_TEMPLATE_ARGUMENT_ID,
      "json",
      AFFECTED_RESOURCES_ARGUMENT_ID,
      OWNER_USERS_ARGUMENT_ID,
      OWNER_TEAMS_ARGUMENT_ID,
    ]);

    const setting: Argument = argumentOf(
      CREATE_ONE_INCIDENT,
      INCIDENT_TEMPLATE_ARGUMENT_ID,
    );

    expect(setting.name).toBe("Incident Template");
    expect(setting.type).toBe(ComponentInputType.IncidentTemplateSelect);
    expect(setting.required).toBe(false);
    expect(setting.description).toContain(
      "Anything you set in JSON Object wins",
    );
  });

  test("JSON Object says what it holds once a template is picked", () => {
    expect(JSON_OBJECT.required).toBe(true);
    expect(JSON_OBJECT.notRequiredWhen).toEqual({
      argumentId: INCIDENT_TEMPLATE_ARGUMENT_ID,
    });
    expect(JSON_OBJECT.description).toContain(
      "With a template picked, only what should differ from it.",
    );
  });

  test("a record with no templates keeps the one JSON Object setting, required", () => {
    expect(
      CREATE_ONE_LABEL.arguments.map((argument: Argument): string => {
        return argument.id;
      }),
    ).toEqual(["json"]);
    expect(
      argumentOf(CREATE_ONE_LABEL, "json").notRequiredWhen,
    ).toBeUndefined();
    expect(argumentOf(CREATE_ONE_LABEL, "json").description).not.toContain(
      "template",
    );
  });

  test("Create Many Incident has no template setting", () => {
    const createMany: ComponentMetadata = BaseModelComponents.getComponents(
      new Incident(),
    ).find((component: ComponentMetadata): boolean => {
      return component.id === "incident-create-many";
    })!;

    expect(
      createMany.arguments.map((argument: Argument): string => {
        return argument.id;
      }),
    ).toEqual(["json-array"]);
  });
});

describe("JSON Object is required until a template is picked", () => {
  test.each([
    ["no template setting", {}],
    ["an empty one", { [INCIDENT_TEMPLATE_ARGUMENT_ID]: "" }],
    ["one of spaces", { [INCIDENT_TEMPLATE_ARGUMENT_ID]: "   " }],
    ["one that is not text", { [INCIDENT_TEMPLATE_ARGUMENT_ID]: 7 }],
  ] as Array<[string, JSONObject]>)(
    "%s: required",
    (_case: string, values: JSONObject) => {
      expect(isArgumentRequired(JSON_OBJECT, values)).toBe(true);
    },
  );

  test.each([
    ["a template", { [INCIDENT_TEMPLATE_ARGUMENT_ID]: TEMPLATE_ID }],
    [
      "a template from an earlier step's value",
      {
        [INCIDENT_TEMPLATE_ARGUMENT_ID]:
          "{{local.components.find-1.returnValues.model._id}}",
      },
    ],
  ] as Array<[string, JSONObject]>)(
    "%s: optional",
    (_case: string, values: JSONObject) => {
      expect(isArgumentRequired(JSON_OBJECT, values)).toBe(false);
    },
  );

  test("a rule with values still lifts it only for those values", () => {
    const conditional: Argument = {
      ...JSON_OBJECT,
      notRequiredWhen: { argumentId: "operator", values: ["is empty"] },
    };

    expect(isArgumentRequired(conditional, { operator: "is empty" })).toBe(
      false,
    );
    expect(isArgumentRequired(conditional, { operator: "==" })).toBe(true);
  });
});

describe("the workflow's checks agree", () => {
  function missing(args: JSONObject): Array<string> {
    const node: (
      id: string,
      metadata: ComponentMetadata,
      nodeArgs: JSONObject,
    ) => LintGraphNode = (
      id: string,
      metadata: ComponentMetadata,
      nodeArgs: JSONObject,
    ): LintGraphNode => {
      return {
        id: id,
        data: {
          error: "",
          id: `${metadata.id}-1`,
          nodeType: NodeType.Node,
          metadata: metadata,
          metadataId: metadata.id,
          internalId: `${id}-internal`,
          arguments: nodeArgs,
          returnValues: {},
          componentType: metadata.componentType,
        },
      };
    };

    const result: WorkflowLintResult = lintWorkflowGraph({
      nodes: [node("n1", MANUAL, {}), node("n2", CREATE_ONE_INCIDENT, args)],
      edges: [{ source: "n1", target: "n2" }],
    });

    return result.issues
      .filter((issue: WorkflowLintIssue): boolean => {
        return issue.rule === WorkflowLintRule.MissingRequiredArgument;
      })
      .map((issue: WorkflowLintIssue): string => {
        return issue.message;
      });
  }

  test("a step with neither a template nor a JSON Object is not set up", () => {
    expect(missing({})).toEqual(['"JSON Object" is required but empty.']);
  });

  test("a step with a template and no JSON Object is", () => {
    expect(missing({ [INCIDENT_TEMPLATE_ARGUMENT_ID]: TEMPLATE_ID })).toEqual(
      [],
    );
  });

  test("so is one with a JSON Object and no template, as before", () => {
    expect(missing({ json: { title: "Checkout is down" } })).toEqual([]);
  });
});

describe("the list a setting picked from the project's records offers", () => {
  test("Incident Template lists the project's incident templates by name", () => {
    const source: RecordChoiceSource | null = getRecordChoiceSource(
      ComponentInputType.IncidentTemplateSelect,
    );

    expect(source?.modelType).toBe(IncidentTemplate);
    expect(source?.labelColumn).toBe("templateName");
    expect(source?.excludesCurrentWorkflow).toBe(false);
  });

  test("Workflow lists the project's workflows, leaving out the one being edited", () => {
    const source: RecordChoiceSource | null = getRecordChoiceSource(
      ComponentInputType.WorkflowSelect,
    );

    expect(source?.modelType).toBe(Workflow);
    expect(source?.labelColumn).toBe("name");
    expect(source?.excludesCurrentWorkflow).toBe(true);
  });

  test("a Page step's Severity lists the project's alert severities, the most severe first", () => {
    const source: RecordChoiceSource | null = getRecordChoiceSource(
      ComponentInputType.AlertSeveritySelect,
    );

    expect(source?.modelType).toBe(AlertSeverity);
    expect(source?.labelColumn).toBe("name");
    // The project's own order, not the alphabet: "Critical" before "High".
    expect(source?.sortColumn).toBe("order");
    expect(source?.excludesCurrentWorkflow).toBe(false);
  });

  test("the Huntress trigger's incident severities list the project's incident severities, the most severe first", () => {
    const source: RecordChoiceSource | null = getRecordChoiceSource(
      ComponentInputType.IncidentSeveritySelect,
    );

    expect(source?.modelType).toBe(IncidentSeverity);
    expect(source?.labelColumn).toBe("name");
    // The project's own order, as Incidents > Settings > Incident Severity lists them.
    expect(source?.sortColumn).toBe("order");
    expect(source?.excludesCurrentWorkflow).toBe(false);

    const huntress: ComponentMetadata = Components.find(
      (component: ComponentMetadata): boolean => {
        return component.id === ComponentID.HuntressIncidentReport;
      },
    )!;

    expect(getRecordChoiceTypes(huntress.arguments)).toEqual([
      ComponentInputType.IncidentSeveritySelect,
    ]);
  });

  test("Runbook lists the project's runbooks", () => {
    const source: RecordChoiceSource | null = getRecordChoiceSource(
      ComponentInputType.RunbookSelect,
    );

    expect(source?.modelType).toBe(Runbook);
    expect(source?.labelColumn).toBe("name");
    expect(source?.excludesCurrentWorkflow).toBe(false);
    expect(source?.searchesServer).toBe(true);
  });

  test("the other two are in the order of their names", () => {
    for (const type of [
      ComponentInputType.IncidentTemplateSelect,
      ComponentInputType.WorkflowSelect,
      ComponentInputType.RunbookSelect,
    ]) {
      expect(getRecordChoiceSource(type)?.sortColumn).toBeUndefined();
    }
  });

  test("no other setting is a list of records", () => {
    for (const type of Object.values(ComponentInputType)) {
      if (
        type === ComponentInputType.IncidentTemplateSelect ||
        type === ComponentInputType.WorkflowSelect ||
        type === ComponentInputType.AlertSeveritySelect ||
        type === ComponentInputType.IncidentSeveritySelect ||
        type === ComponentInputType.RunbookSelect
      ) {
        continue;
      }

      expect({ type, source: getRecordChoiceSource(type) }).toEqual({
        type,
        source: null,
      });
    }
  });

  test("a step's list settings, each once, in their order", () => {
    expect(getRecordChoiceTypes(CREATE_ONE_INCIDENT.arguments)).toEqual([
      ComponentInputType.IncidentTemplateSelect,
    ]);
    expect(getRecordChoiceTypes(CREATE_ONE_LABEL.arguments)).toEqual([]);
    expect(getRecordChoiceTypes(undefined)).toEqual([]);

    // Each Page step has the one: its Severity.
    for (const id of [
      ComponentID.PageUsers,
      ComponentID.PageTeam,
      ComponentID.PageOnCall,
      ComponentID.PageOnCallPolicy,
    ]) {
      expect(
        getRecordChoiceTypes(
          Components.find((component: ComponentMetadata): boolean => {
            return component.id === id;
          })!.arguments,
        ),
      ).toEqual([ComponentInputType.AlertSeveritySelect]);
    }
  });

  test("the severities come from the API in the project's order, each offered by name as its ID", async () => {
    const critical: AlertSeverity = new AlertSeverity();
    critical._id = "5e000000-0000-4000-8000-0000000000c1";
    critical.name = "Critical";

    const high: AlertSeverity = new AlertSeverity();
    high._id = "5e000000-0000-4000-8000-0000000000c2";
    high.name = "High";

    const low: AlertSeverity = new AlertSeverity();
    low._id = "5e000000-0000-4000-8000-0000000000c3";
    low.name = "Low";

    // As the API answers a list sorted by order: not the alphabet's.
    getList.mockResolvedValue({
      data: [critical, high, low],
      count: 3,
      skip: 0,
      limit: LIMIT_PER_PROJECT,
    } as never);

    expect(
      await loadRecordChoices({
        type: ComponentInputType.AlertSeveritySelect,
        workflowId: new ObjectID(WORKFLOW_ID),
      }),
    ).toEqual([
      { label: "Critical", value: "5e000000-0000-4000-8000-0000000000c1" },
      { label: "High", value: "5e000000-0000-4000-8000-0000000000c2" },
      { label: "Low", value: "5e000000-0000-4000-8000-0000000000c3" },
    ]);

    const request: JSONObject = getList.mock.calls[0]![0];

    expect(request["modelType"]).toBe(AlertSeverity);
    // With the archive switch, so an archived one can be told apart.
    expect(request["select"]).toEqual({
      _id: true,
      name: true,
      isArchived: true,
    });
    expect(request["sort"]).toEqual({ order: SortOrder.Ascending });
    expect(request["limit"]).toBe(LIMIT_PER_PROJECT);
    // Listed as the person editing the workflow: the project comes from their session.
    expect(request["query"]).toEqual({});
  });

  test("an archived severity comes last, marked Archived, and can't be picked", async () => {
    const critical: AlertSeverity = new AlertSeverity();
    critical._id = "5e000000-0000-4000-8000-0000000000c1";
    critical.name = "Critical";
    critical.isArchived = false;

    const retired: AlertSeverity = new AlertSeverity();
    retired._id = "5e000000-0000-4000-8000-0000000000c2";
    retired.name = "[DONOTUSE] Very critical";
    retired.isArchived = true;

    const low: AlertSeverity = new AlertSeverity();
    low._id = "5e000000-0000-4000-8000-0000000000c3";
    low.name = "Low";
    low.isArchived = false;

    getList.mockResolvedValue({
      data: [critical, retired, low],
      count: 3,
      skip: 0,
      limit: LIMIT_PER_PROJECT,
    } as never);

    /*
     * A step that already names it still shows it - a workflow keeps
     * running as it was built - but nobody picks it for a step again.
     */
    expect(
      await loadRecordChoices({
        type: ComponentInputType.AlertSeveritySelect,
        workflowId: new ObjectID(WORKFLOW_ID),
      }),
    ).toEqual([
      { label: "Critical", value: "5e000000-0000-4000-8000-0000000000c1" },
      { label: "Low", value: "5e000000-0000-4000-8000-0000000000c3" },
      {
        // The dropdown draws the Archived tag beside it (ArchivedTag).
        label: "[DONOTUSE] Very critical",
        value: "5e000000-0000-4000-8000-0000000000c2",
        isArchived: true,
        isDisabled: true,
      },
    ]);
  });

  /*
   * A project's templates and workflows may be more than one read lists: the
   * settings read the first 10,000 by name, so one past them could not be
   * picked and one a step held showed blank (#10764). They search the server
   * as they are typed in, and read what a step holds by its ID
   * (WorkflowRecordChoicesPastTheCap draws them on a project of 10,000+).
   */
  test("Incident Template searches the server by the template's name, a held one read by its ID", async () => {
    expect(
      getRecordChoiceDropdownModal({
        type: ComponentInputType.IncidentTemplateSelect,
        workflowId: new ObjectID(WORKFLOW_ID),
      }),
    ).toEqual({
      type: IncidentTemplate,
      labelField: "templateName",
      valueField: "_id",
      // A deleted one - or one the person may not read - is not blank.
      notFoundLabel: ENTITY_DROPDOWN_NOT_FOUND_LABEL,
    });

    // Nothing is read up front for it.
    expect(
      await loadRecordChoices({
        type: ComponentInputType.IncidentTemplateSelect,
        workflowId: new ObjectID(WORKFLOW_ID),
      }),
    ).toEqual([]);
    expect(getList).not.toHaveBeenCalled();
  });

  test("Workflow searches the server, never offering the workflow being edited", async () => {
    const modal: RecordChoiceDropdownModal | null =
      getRecordChoiceDropdownModal({
        type: ComponentInputType.WorkflowSelect,
        workflowId: new ObjectID(WORKFLOW_ID),
      });

    expect(modal?.type).toBe(Workflow);
    expect(modal?.labelField).toBe("name");
    expect(modal?.valueField).toBe("_id");
    expect(modal?.notFoundLabel).toBe(ENTITY_DROPDOWN_NOT_FOUND_LABEL);
    // Every search the dropdown sends leaves it out (a workflow cannot run itself).
    expect(modal?.query).toEqual({
      _id: new NotEqual<string>(WORKFLOW_ID),
    });

    expect(
      await loadRecordChoices({
        type: ComponentInputType.WorkflowSelect,
        workflowId: new ObjectID(WORKFLOW_ID),
      }),
    ).toEqual([]);
    expect(getList).not.toHaveBeenCalled();
  });

  test("the severities are read whole as the settings open, in the project's order: they search nothing", () => {
    for (const type of [
      ComponentInputType.AlertSeveritySelect,
      ComponentInputType.IncidentSeveritySelect,
    ]) {
      expect(
        getRecordChoiceDropdownModal({
          type: type,
          workflowId: new ObjectID(WORKFLOW_ID),
        }),
      ).toBeNull();
    }

    expect(
      getRecordChoiceTypesReadWhole(CREATE_ONE_INCIDENT.arguments),
    ).toEqual([]);

    const pageUsers: ComponentMetadata = Components.find(
      (component: ComponentMetadata): boolean => {
        return component.id === ComponentID.PageUsers;
      },
    )!;

    expect(getRecordChoiceTypesReadWhole(pageUsers.arguments)).toEqual([
      ComponentInputType.AlertSeveritySelect,
    ]);
  });

  test("a setting that lists no records asks the API for nothing", async () => {
    expect(
      await loadRecordChoices({
        type: ComponentInputType.Text,
        workflowId: new ObjectID(WORKFLOW_ID),
      }),
    ).toEqual([]);
    expect(getList).not.toHaveBeenCalled();
  });
});
