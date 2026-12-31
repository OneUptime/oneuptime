/*
 * The create-from-template payload builder.
 *
 * These assertions exist because every failure mode in this path is silent.
 * An unresolved {{local.variables.…}} reference is not an error at run time —
 * VMAPI leaves the literal text in place and the run reports success — so a
 * workflow assembled slightly wrong looks perfectly healthy while posting
 * braces to Slack. And a WorkflowVariable created without an explicit
 * isSecret is a 400 from the API, because the column is required and its
 * declared defaultValue is not an isDefaultValueColumn.
 */

import { describe, expect, test } from "@jest/globals";
import ObjectID from "Common/Types/ObjectID";
import PostmortemActionItemStatus from "Common/Types/Incident/PostmortemActionItemStatus";
import { JSONObject } from "Common/Types/JSON";
import ColumnLength from "Common/Types/Database/ColumnLength";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowVariable from "Common/Models/DatabaseModels/WorkflowVariable";
import {
  JIRA_LINK_LABEL,
  WorkflowTemplate,
  WorkflowTemplateCategory,
  WorkflowTemplateVariable,
  getTemplateGraphSpec,
  getWorkflowTemplate,
  getWorkflowTemplates,
  getWorkflowTemplatesByCategory,
} from "Common/Types/Workflow/Templates";
import {
  TemplateVariableEdit,
  WHO_TO_PAGE_REQUIRED_MESSAGE,
  WhoToPageQuestion,
  applyTemplateVariableValuesToGraph,
  buildWorkflowFromTemplate,
  buildWorkflowVariables,
  editTemplateVariable,
  getWhoToPageQuestions,
  referenceForVariable,
  templateVariableNamesAreValid,
  templateVariablesToFill,
  validateTemplateVariableValues,
  validateWhoToPage,
} from "../../FeatureSet/Dashboard/src/Utils/Workflow/WorkflowTemplateCreateUtil";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import {
  OAuth2ClientAuthenticationMethod,
  OAuth2GrantType,
  WorkflowVariableType,
} from "Common/Types/Workflow/WorkflowVariableOAuth";
import { FastestRun, fastestRun } from "Common/Tests/Helpers/FastestRun";

const projectId: ObjectID = ObjectID.generate();
const workflowId: ObjectID = ObjectID.generate();

let counter: number = 0;

type GenerateIdFunction = () => string;

const generateId: GenerateIdFunction = (): string => {
  counter++;
  return `generated-${counter}`;
};

/** A template with a required secret and nothing else. */
const slackTemplate: WorkflowTemplate = getWorkflowTemplate(
  "incident-created-slack",
) as WorkflowTemplate;

/** A template carrying optional variables, which is the interesting case. */
const emailTemplate: WorkflowTemplate = getWorkflowTemplate(
  "scheduled-email-digest",
) as WorkflowTemplate;

type NodeArgumentsFunction = (
  graph: JSONObject,
  componentId: string,
) => JSONObject;

const argumentsOfComponent: NodeArgumentsFunction = (
  graph: JSONObject,
  componentId: string,
): JSONObject => {
  const node: JSONObject = (graph["nodes"] as Array<JSONObject>).find(
    (candidate: JSONObject) => {
      return (candidate["data"] as JSONObject)["id"] === componentId;
    },
  ) as JSONObject;

  return (node["data"] as JSONObject)["arguments"] as JSONObject;
};

type FilledValuesFunction = (
  template: WorkflowTemplate,
  known?: Record<string, string>,
) => Record<string, string>;

/**
 * A value for every variable a template declares, required or not, taken from
 * `known` where it has one. Filling everything is the case where the wizard
 * writes the most rows.
 */
const filledValuesFor: FilledValuesFunction = (
  template: WorkflowTemplate,
  known?: Record<string, string>,
): Record<string, string> => {
  const values: Record<string, string> = {};

  for (const variable of template.variables) {
    values[variable.name] =
      known?.[variable.name] || `value-for-${variable.name}`;
  }

  return values;
};

describe("referenceForVariable", () => {
  test("produces the exact form the runtime resolves", () => {
    expect(referenceForVariable("slackWebhookUrl")).toBe(
      "{{local.variables.slackWebhookUrl}}",
    );
  });

  /*
   * Whitespace inside the braces is the classic silent failure: VMAPI hands
   * the untrimmed capture to deepFind, so it resolves to nothing.
   */
  test("puts no whitespace inside the braces", () => {
    expect(referenceForVariable("apiUrl")).not.toMatch(/{{\s|\s}}/);
  });
});

describe("templateVariableNamesAreValid", () => {
  test("every shipped template passes", () => {
    for (const template of getWorkflowTemplates()) {
      expect({
        template: template.id,
        valid: templateVariableNamesAreValid(template),
      }).toEqual({ template: template.id, valid: true });
    }
  });

  test("a name with a dot is rejected, because paths split on dots", () => {
    expect(
      templateVariableNamesAreValid({
        ...slackTemplate,
        variables: [
          {
            name: "slack.url",
            title: "Slack",
            description: "d",
            placeholder: "p",
            required: true,
            isSecret: true,
          },
        ],
      }),
    ).toBe(false);
  });

  test("a name with a space is rejected", () => {
    expect(
      templateVariableNamesAreValid({
        ...slackTemplate,
        variables: [
          {
            name: "slack url",
            title: "Slack",
            description: "d",
            placeholder: "p",
            required: true,
            isSecret: true,
          },
        ],
      }),
    ).toBe(false);
  });
});

/*
 * What typing into a setting does to the Configure step's values. The Jira
 * API URL is filled in from the Jira Site URL (prefilledFrom) until someone
 * types into it, trimmed and without the slashes a site may end with: the
 * requests append /rest/api/3/... to it.
 */
describe("editTemplateVariable", () => {
  const LINKING_TEMPLATE_ID: string = "jira-comment-to-incident-private-note";

  type TypeFunction = (
    edit: TemplateVariableEdit,
    variableName: string,
    value: string,
  ) => TemplateVariableEdit;

  const typeInto: TypeFunction = (
    edit: TemplateVariableEdit,
    variableName: string,
    value: string,
  ): TemplateVariableEdit => {
    return editTemplateVariable({
      template: getWorkflowTemplate(LINKING_TEMPLATE_ID) as WorkflowTemplate,
      values: edit.values,
      typedVariableNames: edit.typedVariableNames,
      variableName: variableName,
      value: value,
    });
  };

  const START: TemplateVariableEdit = {
    values: {},
    typedVariableNames: [],
    changedVariableNames: [],
  };

  test("typing the Jira Site URL fills in the Jira API URL, and nothing else", () => {
    const edit: TemplateVariableEdit = typeInto(
      START,
      "jiraSiteUrl",
      "https://acme.atlassian.net",
    );

    expect(edit).toEqual({
      values: {
        jiraSiteUrl: "https://acme.atlassian.net",
        jiraBaseUrl: "https://acme.atlassian.net",
      },
      typedVariableNames: ["jiraSiteUrl"],
      changedVariableNames: ["jiraSiteUrl", "jiraBaseUrl"],
    });
  });

  test("the Jira API URL is filled in trimmed and without the slashes the site ends with", () => {
    for (const [typed, filled] of [
      ["https://acme.atlassian.net/", "https://acme.atlassian.net"],
      ["  https://example.com/jira//  ", "https://example.com/jira"],
      ["https://", "https:"],
      ["", ""],
    ]) {
      const edit: TemplateVariableEdit = typeInto(
        START,
        "jiraSiteUrl",
        typed as string,
      );

      expect({ typed, site: edit.values["jiraSiteUrl"] }).toEqual({
        typed,
        site: typed,
      });
      expect({ typed, api: edit.values["jiraBaseUrl"] }).toEqual({
        typed,
        api: filled,
      });
    }
  });

  test("once typed into, the Jira API URL keeps what was typed there", () => {
    let edit: TemplateVariableEdit = typeInto(
      START,
      "jiraSiteUrl",
      "https://acme.atlassian.net",
    );

    edit = typeInto(
      edit,
      "jiraBaseUrl",
      "https://api.atlassian.com/ex/jira/7a3c1b2e-cloud-id",
    );
    edit = typeInto(edit, "jiraSiteUrl", "https://jira.acme.example");

    expect(edit.values).toEqual({
      jiraSiteUrl: "https://jira.acme.example",
      jiraBaseUrl: "https://api.atlassian.com/ex/jira/7a3c1b2e-cloud-id",
    });
    expect(edit.changedVariableNames).toEqual(["jiraSiteUrl"]);
    expect(edit.typedVariableNames.sort()).toEqual(
      ["jiraBaseUrl", "jiraSiteUrl"].sort(),
    );
  });

  test("emptying the Jira API URL lets it follow the Jira Site URL again", () => {
    let edit: TemplateVariableEdit = typeInto(
      START,
      "jiraBaseUrl",
      "https://api.atlassian.com/ex/jira/7a3c1b2e-cloud-id",
    );

    edit = typeInto(edit, "jiraBaseUrl", "");

    expect(edit.typedVariableNames).toEqual([]);

    edit = typeInto(edit, "jiraSiteUrl", "https://acme.atlassian.net");

    expect(edit.values["jiraBaseUrl"]).toBe("https://acme.atlassian.net");
  });

  test("a template that asks for no Jira Site URL fills its Jira API URL in from nothing", () => {
    const edit: TemplateVariableEdit = editTemplateVariable({
      template: getWorkflowTemplate(
        "jira-create-issue-for-incident",
      ) as WorkflowTemplate,
      values: {},
      typedVariableNames: [],
      variableName: "jiraProjectKey",
      value: "OPS",
    });

    expect(edit.values).toEqual({ jiraProjectKey: "OPS" });
    expect(edit.changedVariableNames).toEqual(["jiraProjectKey"]);
  });

  // A loop, not a pattern: a megabyte of slashes is read at once.
  test("a site that is a megabyte of slashes is filled in at once", () => {
    const timed: FastestRun<void> = fastestRun({
      run: (): void => {
        const edit: TemplateVariableEdit = typeInto(
          START,
          "jiraSiteUrl",
          `https://${"/".repeat(1024 * 1024)}`,
        );

        expect(edit.values["jiraBaseUrl"]).toBe("https:");
      },
      limitInMs: 1000,
    });
    expect(timed.inMs).toBeLessThan(1000);
  });
});

describe("templateVariablesToFill", () => {
  test("a blank workflow needs no configuration step", () => {
    expect(templateVariablesToFill(null)).toEqual([]);
  });

  test("a zero-config template needs no configuration step", () => {
    expect(
      templateVariablesToFill(
        getWorkflowTemplate("manual-log") as WorkflowTemplate,
      ),
    ).toEqual([]);
  });

  test("a template with variables reports them", () => {
    expect(templateVariablesToFill(slackTemplate).length).toBeGreaterThan(0);
  });
});

describe("validateTemplateVariableValues", () => {
  test("accepts a filled required variable", () => {
    expect(
      validateTemplateVariableValues(slackTemplate, {
        slackWebhookUrl: "https://hooks.slack.com/services/T/B/X",
      }),
    ).toEqual({});
  });

  test("rejects a missing required variable", () => {
    const errors: JSONObject = validateTemplateVariableValues(
      slackTemplate,
      {},
    ) as unknown as JSONObject;

    expect(Object.keys(errors)).toEqual(["slackWebhookUrl"]);
  });

  test("whitespace is not a value", () => {
    expect(
      Object.keys(
        validateTemplateVariableValues(slackTemplate, {
          slackWebhookUrl: "   ",
        }),
      ),
    ).toEqual(["slackWebhookUrl"]);
  });

  test("optional variables may be left blank", () => {
    const errors: Record<string, string> = validateTemplateVariableValues(
      emailTemplate,
      {
        smtpHost: "smtp.example.com",
        smtpPort: "587",
        emailFrom: "a@example.com",
        emailTo: "b@example.com",
      },
    );

    expect(errors).toEqual({});
  });

  test("names every required field that is missing, not just the first", () => {
    const errors: Record<string, string> = validateTemplateVariableValues(
      emailTemplate,
      {},
    );

    expect(Object.keys(errors).sort()).toEqual(
      emailTemplate.variables
        .filter((variable: WorkflowTemplateVariable) => {
          return variable.required;
        })
        .map((variable: WorkflowTemplateVariable) => {
          return variable.name;
        })
        .sort(),
    );
  });
});

describe("buildWorkflowFromTemplate", () => {
  test("a blank workflow gets an empty graph, not a missing one", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "My workflow",
      description: "Something",
      projectId: projectId,
      template: null,
      generateId: generateId,
    });

    expect(workflow.graph).toEqual({ nodes: [], edges: [] });
  });

  /*
   * saveTriggerFromGraph writes triggerId: null for a graph with no trigger
   * nodes, which is what makes a blank workflow safe to create through the
   * ordinary path.
   */
  test("a blank workflow carries no trigger", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "My workflow",
      description: "",
      projectId: projectId,
      template: null,
      generateId: generateId,
    });

    expect((workflow.graph as JSONObject)["nodes"]).toEqual([]);
  });

  test("it is created switched off, whatever the template", () => {
    for (const template of getWorkflowTemplates()) {
      const workflow: Workflow = buildWorkflowFromTemplate({
        name: "n",
        description: "d",
        projectId: projectId,
        template: template,
        values: {},
        generateId: generateId,
      });

      expect({ template: template.id, isEnabled: workflow.isEnabled }).toEqual({
        template: template.id,
        isEnabled: false,
      });
    }
  });

  test("name and description are trimmed", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "  Padded  ",
      description: "  Also padded  ",
      projectId: projectId,
      template: null,
      generateId: generateId,
    });

    expect(workflow.name).toBe("Padded");
    expect(workflow.description).toBe("Also padded");
  });

  test("the project is stamped on it", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: null,
      generateId: generateId,
    });

    expect(workflow.projectId).toBe(projectId);
  });

  test("a template's graph is built with its nodes and edges", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: slackTemplate,
      values: { slackWebhookUrl: "https://hooks.slack.com/x" },
      generateId: generateId,
    });

    const graph: JSONObject = workflow.graph as JSONObject;

    expect((graph["nodes"] as Array<JSONObject>).length).toBeGreaterThan(0);
    expect((graph["edges"] as Array<JSONObject>).length).toBeGreaterThan(0);
  });

  /*
   * The value goes into a WorkflowVariable row, NOT into the graph. The graph
   * keeps the reference, which is what lets the value be changed later without
   * editing the workflow.
   */
  test("a filled variable leaves the reference in the graph", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: slackTemplate,
      values: { slackWebhookUrl: "https://hooks.slack.com/secret" },
      generateId: generateId,
    });

    const args: JSONObject = argumentsOfComponent(
      workflow.graph as JSONObject,
      "slack-1",
    );

    expect(args["webhook-url"]).toBe("{{local.variables.slackWebhookUrl}}");
  });

  test("the typed value is never written into the graph", () => {
    const secret: string = "https://hooks.slack.com/super-secret";

    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: slackTemplate,
      values: { slackWebhookUrl: secret },
      generateId: generateId,
    });

    expect(JSON.stringify(workflow.graph)).not.toContain(secret);
  });

  /*
   * A blank optional variable gets no row, so leaving its reference behind
   * would ship "{{local.variables.smtpUsername}}" as the SMTP username.
   */
  test("a blank optional variable has its argument dropped", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: emailTemplate,
      values: {
        smtpHost: "smtp.example.com",
        smtpPort: "587",
        emailFrom: "a@example.com",
        emailTo: "b@example.com",
      },
      generateId: generateId,
    });

    const args: JSONObject = argumentsOfComponent(
      workflow.graph as JSONObject,
      "send-email-1",
    );

    expect(args["smtp-username"]).toBeUndefined();
    expect(args["smtp-password"]).toBeUndefined();
    expect(args["smtp-host"]).toBe("{{local.variables.smtpHost}}");
  });

  test("a filled optional variable keeps its argument", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: emailTemplate,
      values: {
        smtpHost: "smtp.example.com",
        smtpPort: "587",
        smtpUsername: "someone",
        smtpPassword: "hunter2",
        emailFrom: "a@example.com",
        emailTo: "b@example.com",
      },
      generateId: generateId,
    });

    const args: JSONObject = argumentsOfComponent(
      workflow.graph as JSONObject,
      "send-email-1",
    );

    expect(args["smtp-username"]).toBe("{{local.variables.smtpUsername}}");
    expect(args["smtp-password"]).toBe("{{local.variables.smtpPassword}}");
  });

  test("building twice does not disturb the shipped template", () => {
    const first: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: emailTemplate,
      values: { smtpHost: "h", smtpPort: "1", emailFrom: "a", emailTo: "b" },
      generateId: generateId,
    });

    expect(
      argumentsOfComponent(first.graph as JSONObject, "send-email-1")[
        "smtp-username"
      ],
    ).toBeUndefined();

    const second: Workflow = buildWorkflowFromTemplate({
      name: "n",
      description: "d",
      projectId: projectId,
      template: emailTemplate,
      values: {
        smtpHost: "h",
        smtpPort: "1",
        smtpUsername: "u",
        smtpPassword: "p",
        emailFrom: "a",
        emailTo: "b",
      },
      generateId: generateId,
    });

    expect(
      argumentsOfComponent(second.graph as JSONObject, "send-email-1")[
        "smtp-username"
      ],
    ).toBe("{{local.variables.smtpUsername}}");
  });

  test("every shipped template builds without throwing", () => {
    for (const template of getWorkflowTemplates()) {
      expect(() => {
        return buildWorkflowFromTemplate({
          name: template.workflowName,
          description: template.workflowDescription,
          projectId: projectId,
          template: template,
          values: {},
          generateId: generateId,
        });
      }).not.toThrow();
    }
  });
});

describe("applyTemplateVariableValuesToGraph", () => {
  test("an all-filled template's graph is returned untouched", () => {
    const graph: JSONObject = {
      nodes: [
        {
          data: {
            id: "slack-1",
            arguments: { "webhook-url": "{{local.variables.slackWebhookUrl}}" },
          },
        },
      ],
      edges: [],
    };

    const result: JSONObject = applyTemplateVariableValuesToGraph({
      graph: graph,
      template: slackTemplate,
      values: { slackWebhookUrl: "https://hooks.slack.com/x" },
    });

    expect(argumentsOfComponent(result, "slack-1")["webhook-url"]).toBe(
      "{{local.variables.slackWebhookUrl}}",
    );
  });

  test("an argument that merely mentions an unfilled variable is left alone", () => {
    const graph: JSONObject = {
      nodes: [
        {
          data: {
            id: "log-1",
            arguments: {
              value: "Sending to {{local.variables.smtpUsername}} now",
            },
          },
        },
      ],
      edges: [],
    };

    const result: JSONObject = applyTemplateVariableValuesToGraph({
      graph: graph,
      template: emailTemplate,
      values: {},
    });

    expect(argumentsOfComponent(result, "log-1")["value"]).toBe(
      "Sending to {{local.variables.smtpUsername}} now",
    );
  });

  test("a graph with no nodes key does not throw", () => {
    expect(() => {
      return applyTemplateVariableValuesToGraph({
        graph: {},
        template: emailTemplate,
        values: {},
      });
    }).not.toThrow();
  });

  /*
   * #9358: an optional setting a script reads beside others, marked
   * emptyWhenBlank, sits inside the script's JSON arguments. Left blank, it
   * gets no workflow variable, so the reference would reach the script as
   * literal braces, with a warning in every run's log. It is written as
   * empty text instead, and the arguments stay JSON.
   */
  describe("a setting written as empty text when it is left blank", () => {
    const dynamicsTemplates: Array<WorkflowTemplate> = [
      getWorkflowTemplate("dynamics-create-case-for-incident"),
      getWorkflowTemplate("dynamics-create-case-for-alert"),
    ] as Array<WorkflowTemplate>;

    const scriptArguments: (
      template: WorkflowTemplate,
      values: Record<string, string>,
    ) => JSONObject = (
      template: WorkflowTemplate,
      values: Record<string, string>,
    ): JSONObject => {
      const workflow: Workflow = buildWorkflowFromTemplate({
        name: template.workflowName,
        description: template.workflowDescription,
        projectId: projectId,
        template: template,
        values: values,
        generateId: generateId,
      });

      return JSON.parse(
        argumentsOfComponent(workflow.graph as JSONObject, "prepare-case-1")[
          "arguments"
        ] as string,
      ) as JSONObject;
    };

    test.each(
      dynamicsTemplates.map(
        (template: WorkflowTemplate): [string, WorkflowTemplate] => {
          return [template.id, template];
        },
      ),
    )(
      "%s: left blank, the Configuration Item Column is empty text, and gets no variable",
      (_id: string, template: WorkflowTemplate) => {
        const values: Record<string, string> = {
          ...filledValuesFor(template),
          dynamicsConfigurationItemColumn: "",
        };

        const args: JSONObject = scriptArguments(template, values);

        expect(args["configurationItemColumn"]).toBe("");
        // The settings that were filled in keep their references.
        expect(args["linkColumn"]).toBe(
          "{{local.variables.dynamicsLinkColumn}}",
        );
        expect(
          buildWorkflowVariables({
            template: template,
            values: values,
            workflowId: workflowId,
            projectId: projectId,
          }).map((row: WorkflowVariable): string => {
            return String(row.name);
          }),
        ).not.toContain("dynamicsConfigurationItemColumn");
      },
    );

    test.each(
      dynamicsTemplates.map(
        (template: WorkflowTemplate): [string, WorkflowTemplate] => {
          return [template.id, template];
        },
      ),
    )(
      "%s: filled in, it keeps its reference, and gets its variable",
      (_id: string, template: WorkflowTemplate) => {
        const values: Record<string, string> = filledValuesFor(template, {
          dynamicsConfigurationItemColumn: "new_configurationitem",
        });

        expect(
          scriptArguments(template, values)["configurationItemColumn"],
        ).toBe("{{local.variables.dynamicsConfigurationItemColumn}}");
        expect(
          buildWorkflowVariables({
            template: template,
            values: values,
            workflowId: workflowId,
            projectId: projectId,
          }).find((row: WorkflowVariable): boolean => {
            return row.name === "dynamicsConfigurationItemColumn";
          })?.content,
        ).toBe("new_configurationitem");
      },
    );

    test("emptied wherever it sits, however deep, and a whole argument of it is still dropped", () => {
      const template: WorkflowTemplate = {
        ...emailTemplate,
        variables: [
          {
            name: "optionalColumn",
            title: "Optional Column",
            description: "A column.",
            placeholder: "new_column",
            required: false,
            isSecret: false,
            emptyWhenBlank: true,
          },
        ],
      };
      const graph: JSONObject = {
        nodes: [
          {
            data: {
              id: "step-1",
              arguments: {
                whole: "{{local.variables.optionalColumn}}",
                text: '{"column": "{{local.variables.optionalColumn}}"}',
                headers: { "X-Column": "{{local.variables.optionalColumn}}" },
                list: ["{{local.variables.optionalColumn}}", "kept"],
              },
            },
          },
        ],
        edges: [],
      };

      expect(
        argumentsOfComponent(
          applyTemplateVariableValuesToGraph({
            graph: graph,
            template: template,
            values: {},
          }),
          "step-1",
        ),
      ).toEqual({
        text: '{"column": ""}',
        headers: { "X-Column": "" },
        list: ["", "kept"],
      });
    });
  });
});

describe("buildWorkflowVariables", () => {
  test("one row per filled variable", () => {
    const rows: Array<WorkflowVariable> = buildWorkflowVariables({
      template: slackTemplate,
      values: { slackWebhookUrl: "https://hooks.slack.com/x" },
      workflowId: workflowId,
      projectId: projectId,
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]?.name).toBe("slackWebhookUrl");
    expect(rows[0]?.content).toBe("https://hooks.slack.com/x");
  });

  test("the row is scoped to the workflow, which is what makes it local.", () => {
    const rows: Array<WorkflowVariable> = buildWorkflowVariables({
      template: slackTemplate,
      values: { slackWebhookUrl: "https://hooks.slack.com/x" },
      workflowId: workflowId,
      projectId: projectId,
    });

    expect(rows[0]?.workflowId).toBe(workflowId);
    expect(rows[0]?.projectId).toBe(projectId);
  });

  /*
   * isSecret is required by the API and has no usable default, so it must be
   * present and boolean on every row. Sending undefined is a 400.
   */
  test("isSecret is always sent, as a real boolean", () => {
    const rows: Array<WorkflowVariable> = buildWorkflowVariables({
      template: emailTemplate,
      values: {
        smtpHost: "smtp.example.com",
        smtpPort: "587",
        smtpPassword: "hunter2",
        emailFrom: "a@example.com",
        emailTo: "b@example.com",
      },
      workflowId: workflowId,
      projectId: projectId,
    });

    expect(rows.length).toBeGreaterThan(0);

    for (const row of rows) {
      const isSecret: unknown = (row as unknown as { isSecret?: unknown })
        .isSecret;

      expect(typeof isSecret).toBe("boolean");
    }
  });

  test("the secret variable is marked secret and the others are not", () => {
    const rows: Array<WorkflowVariable> = buildWorkflowVariables({
      template: emailTemplate,
      values: {
        smtpHost: "smtp.example.com",
        smtpPort: "587",
        smtpPassword: "hunter2",
        emailFrom: "a@example.com",
        emailTo: "b@example.com",
      },
      workflowId: workflowId,
      projectId: projectId,
    });

    const byName: Record<string, boolean> = {};

    for (const row of rows) {
      byName[row.name as string] = (row as unknown as { isSecret?: boolean })
        .isSecret as boolean;
    }

    expect(byName["smtpPassword"]).toBe(true);
    expect(byName["smtpHost"]).toBe(false);
  });

  test("blank optional variables get no row at all", () => {
    const rows: Array<WorkflowVariable> = buildWorkflowVariables({
      template: emailTemplate,
      values: {
        smtpHost: "smtp.example.com",
        smtpPort: "587",
        emailFrom: "a@example.com",
        emailTo: "b@example.com",
      },
      workflowId: workflowId,
      projectId: projectId,
    });

    const names: Array<string> = rows.map((row: WorkflowVariable) => {
      return row.name as string;
    });

    expect(names).not.toContain("smtpUsername");
    expect(names).not.toContain("smtpPassword");
    expect(names).toContain("smtpHost");
  });

  test("values are trimmed, because a stray space breaks a URL", () => {
    const rows: Array<WorkflowVariable> = buildWorkflowVariables({
      template: slackTemplate,
      values: { slackWebhookUrl: "  https://hooks.slack.com/x  " },
      workflowId: workflowId,
      projectId: projectId,
    });

    expect(rows[0]?.content).toBe("https://hooks.slack.com/x");
  });

  /*
   * The name written to the row and the name inside the reference come from
   * the same string. Runtime lookup is case-sensitive while the uniqueness
   * check is not, so a drift here fails silently rather than loudly.
   */
  test("the row name matches the reference the graph carries", () => {
    for (const template of getWorkflowTemplates()) {
      if (template.variables.length === 0) {
        continue;
      }

      const values: Record<string, string> = {};

      for (const variable of template.variables) {
        values[variable.name] = "value";
      }

      const workflow: Workflow = buildWorkflowFromTemplate({
        name: "n",
        description: "d",
        projectId: projectId,
        template: template,
        values: values,
        generateId: generateId,
      });

      const rows: Array<WorkflowVariable> = buildWorkflowVariables({
        template: template,
        values: values,
        workflowId: workflowId,
        projectId: projectId,
      });

      const serialized: string = JSON.stringify(workflow.graph);

      for (const row of rows) {
        expect({
          template: template.id,
          reference: referenceForVariable(row.name as string),
          present: serialized.includes(
            referenceForVariable(row.name as string),
          ),
        }).toEqual({
          template: template.id,
          reference: referenceForVariable(row.name as string),
          present: true,
        });
      }
    }
  });

  test("a zero-variable template produces no rows", () => {
    expect(
      buildWorkflowVariables({
        template: getWorkflowTemplate("manual-log") as WorkflowTemplate,
        values: {},
        workflowId: workflowId,
        projectId: projectId,
      }),
    ).toEqual([]);
  });

  /*
   * WorkflowVariableService looks for an existing name case-insensitively, so
   * a template asking for both jiraUrl and JiraUrl would pass every check in
   * the wizard and then fail on the second row — after the workflow itself
   * was written, which is exactly the half-created state the rollback exists
   * for. Runtime lookup IS case-sensitive, so the two would not even be
   * interchangeable if the create went through.
   */
  test("no template writes two rows whose names differ only in case", () => {
    for (const template of getWorkflowTemplates()) {
      const rows: Array<WorkflowVariable> = buildWorkflowVariables({
        template: template,
        values: filledValuesFor(template),
        workflowId: workflowId,
        projectId: projectId,
      });

      const lowerCaseNames: Array<string> = rows.map(
        (row: WorkflowVariable) => {
          return (row.name as string).toLowerCase();
        },
      );

      // One row per field, but none for a field kept only as an OAuth 2.0 setting, and one per OAuth 2.0 variable.
      const expectedRows: number =
        template.variables.filter((variable: WorkflowTemplateVariable) => {
          return !variable.isOAuth2SettingOnly;
        }).length + (template.oauth2Variables || []).length;

      expect({
        template: template.id,
        rows: rows.length,
        distinctNames: new Set<string>(lowerCaseNames).size,
      }).toEqual({
        template: template.id,
        rows: expectedRows,
        distinctNames: expectedRows,
      });
    }
  });

  /*
   * name is a ShortText column and description a LongText one. A template
   * whose help text outgrew the column would be rejected by the API on the
   * variable row, again only after the workflow already exists.
   */
  test("every row fits the columns it is written to", () => {
    for (const template of getWorkflowTemplates()) {
      const rows: Array<WorkflowVariable> = buildWorkflowVariables({
        template: template,
        values: filledValuesFor(template),
        workflowId: workflowId,
        projectId: projectId,
      });

      for (const row of rows) {
        expect({
          template: template.id,
          variable: row.name,
          nameFits: (row.name as string).length <= ColumnLength.ShortText,
          descriptionFits:
            (row.description || "").length <= ColumnLength.LongText,
        }).toEqual({
          template: template.id,
          variable: row.name,
          nameFits: true,
          descriptionFits: true,
        });
      }
    }
  });
});

/* ------------------------------- Jira ------------------------------- */

/*
 * The Jira templates are the first whose secret sits inside an OBJECT-valued
 * argument: the API token is referenced from request-headers, and
 * applyTemplateVariableValuesToGraph only ever inspects string arguments.
 * That is fine precisely because every Jira setting is required, so there is
 * never an unfilled reference to strip. Break either half and the result is a
 * 401 from Jira that reads like a wrong token, with the run still reporting
 * success.
 *
 * Every Jira template comes in an incident and an alert version, built from
 * one set of builders, so most of what follows is checked once for each kind.
 * A template is named here by the part it plays, which is also how an alert
 * template is paired with its incident counterpart. The two for a
 * postmortem's action items have no counterpart, and are tested by name.
 */

type JiraTemplateRole =
  | "createIssue"
  | "transition"
  | "privateNoteToComment"
  | "publicNoteToComment"
  | "updateComment"
  | "createFromIssue"
  | "statusToState"
  | "commentToNote"
  | "issueChangesToNote";

/** The order each kind's templates are declared in, OneUptime -> Jira first. */
const JIRA_TEMPLATE_ROLES: Array<JiraTemplateRole> = [
  "createIssue",
  "transition",
  "privateNoteToComment",
  "publicNoteToComment",
  "updateComment",
  "createFromIssue",
  "statusToState",
  "commentToNote",
  "issueChangesToNote",
];

/*
 * Every other OneUptime -> Jira template calls Jira and links nothing in
 * OneUptime, so it only needs to know where Jira's API is and as whom.
 */
const JIRA_API_ONLY_ROLES: Array<JiraTemplateRole> = [
  "transition",
  "privateNoteToComment",
  "publicNoteToComment",
  "updateComment",
];

/*
 * Jira -> OneUptime templates that link the issue in what they write, and
 * call Jira: the site the link goes to first, then the API and the token.
 */
const JIRA_LINKING_AND_CALLING_ROLES: Array<JiraTemplateRole> = [
  "createFromIssue",
  "commentToNote",
];

/*
 * A webhook in and OneUptime's own database out: neither calls Jira. The
 * status template links nothing either, so it asks for nothing; the
 * issue-changes template links the issue in its note, so it asks for the
 * site alone.
 */
const JIRA_WEBHOOK_ONLY_ROLES: Array<JiraTemplateRole> = [
  "statusToState",
  "issueChangesToNote",
];

interface JiraKind {
  /** The record, as the template ids and every line of their text name it. */
  noun: string;
  /** The other kind's record, which nothing of this kind should mention. */
  otherNoun: string;
  /** Each template's id by the part it plays, or null where the kind has none. */
  templateIds: Record<JiraTemplateRole, string | null>;
}

const INCIDENT_JIRA_KIND: JiraKind = {
  noun: "incident",
  otherNoun: "alert",
  templateIds: {
    createIssue: "jira-create-issue-for-incident",
    transition: "jira-transition-issue-on-incident-state",
    privateNoteToComment: "jira-comment-from-incident-private-note",
    publicNoteToComment: "jira-comment-from-incident-public-note",
    updateComment: "jira-comment-on-incident-update",
    createFromIssue: "jira-declare-incident-from-issue",
    statusToState: "jira-status-to-incident-state",
    commentToNote: "jira-comment-to-incident-private-note",
    issueChangesToNote: "jira-issue-changes-to-incident-private-note",
  },
};

/* Alerts have no public notes, so there is nothing for that template to copy. */
const ALERT_JIRA_KIND: JiraKind = {
  noun: "alert",
  otherNoun: "incident",
  templateIds: {
    createIssue: "jira-create-issue-for-alert",
    transition: "jira-transition-issue-on-alert-state",
    privateNoteToComment: "jira-comment-from-alert-private-note",
    publicNoteToComment: null,
    updateComment: "jira-comment-on-alert-update",
    createFromIssue: "jira-create-alert-from-issue",
    statusToState: "jira-status-to-alert-state",
    commentToNote: "jira-comment-to-alert-private-note",
    issueChangesToNote: "jira-issue-changes-to-alert-private-note",
  },
};

const JIRA_KINDS: Array<JiraKind> = [INCIDENT_JIRA_KIND, ALERT_JIRA_KIND];

type TemplateIdsOfFunction = (
  kind: JiraKind,
  roles?: Array<JiraTemplateRole>,
) => Array<string>;

/** The kind's templates in those roles, in that order, skipping any it lacks. */
const templateIdsOf: TemplateIdsOfFunction = (
  kind: JiraKind,
  roles: Array<JiraTemplateRole> = JIRA_TEMPLATE_ROLES,
): Array<string> => {
  const ids: Array<string> = [];

  for (const role of roles) {
    const templateId: string | null = kind.templateIds[role];

    if (templateId) {
      ids.push(templateId);
    }
  }

  return ids;
};

/** Files an issue for a new action item, and puts the issue's address on it. */
const ACTION_ITEM_ISSUE_TEMPLATE_ID: string =
  "jira-create-issue-for-action-item";

/** Closes the action items whose link is an issue that is done. */
const ACTION_ITEM_DONE_TEMPLATE_ID: string = "jira-status-to-action-item";

/** Every Jira template, in the order the picker shows them: incidents, alerts, then action items. */
const JIRA_TEMPLATE_IDS: Array<string> = [
  ...templateIdsOf(INCIDENT_JIRA_KIND),
  ...templateIdsOf(ALERT_JIRA_KIND),
  ACTION_ITEM_ISSUE_TEMPLATE_ID,
  ACTION_ITEM_DONE_TEMPLATE_ID,
];

const JIRA_WEBHOOK_ONLY_TEMPLATE_IDS: Array<string> = [
  ...templateIdsOf(INCIDENT_JIRA_KIND, JIRA_WEBHOOK_ONLY_ROLES),
  ...templateIdsOf(ALERT_JIRA_KIND, JIRA_WEBHOOK_ONLY_ROLES),
  ACTION_ITEM_DONE_TEMPLATE_ID,
];

const JIRA_TOKEN_VARIABLE: string = "jiraBasicAuthToken";

/** The one setting whose help text names the record: it is what the issue links back to. */
const ONEUPTIME_URL_VARIABLE: string = "oneuptimeUrl";

const JIRA_AUTHORIZATION_HEADERS: JSONObject = {
  Authorization: "Basic {{local.variables.jiraBasicAuthToken}}",
};

/** The create-issue template's settings, in the order the wizard asks. */
const JIRA_CREATE_ISSUE_VARIABLE_NAMES: Array<string> = [
  "jiraBaseUrl",
  "jiraBasicAuthToken",
  "jiraProjectKey",
  "jiraIssueType",
  ONEUPTIME_URL_VARIABLE,
];

/** What someone setting the Jira templates up would type. */
const JIRA_VALUES: Record<string, string> = {
  jiraBaseUrl: "https://acme.atlassian.net",
  jiraBasicAuthToken: "cHJpeWFAYWNtZS5jb206QVRBVFQzeEZmR0YwUzNjcjN0",
  jiraProjectKey: "OPS",
  jiraIssueType: "Task",
  oneuptimeUrl: "https://oneuptime.com",
};

/*
 * The Jira Site URL the templates that link the issue ask for: the address
 * people open Jira at. Another address than the API URL here, as it is with
 * a scoped token, so a test can tell the two apart.
 */
const JIRA_SITE_URL_VALUE: string = "https://jira.acme.example";

/** Every Jira setting as typed, to fill in whichever a template asks for. */
const ALL_JIRA_VALUES: Record<string, string> = {
  ...JIRA_VALUES,
  jiraSiteUrl: JIRA_SITE_URL_VALUE,
};

/*
 * What someone at another company would type: every setting differs from
 * ALL_JIRA_VALUES, so a graph built from each shows whether anything typed
 * reached it.
 */
const OTHER_JIRA_VALUES: Record<string, string> = {
  jiraBaseUrl: "https://globex.atlassian.net",
  jiraBasicAuthToken: "c2FtQGdsb2JleC5leGFtcGxlOm5vdC1hLXJlYWwtdG9rZW4=",
  jiraProjectKey: "SUP",
  jiraIssueType: "Bug",
  oneuptimeUrl: "https://status.globex.example",
  jiraSiteUrl: "https://jira.globex.example",
};

/* The message under a Jira Site URL that is not a site's address. */
const JIRA_SITE_URL_MESSAGE: string =
  "Enter only your Jira site's address, such as https://your-company.atlassian.net, not a page in it. On Jira Data Center, enter its base URL, such as https://example.com/jira.";

type TemplateByIdFunction = (templateId: string) => WorkflowTemplate;

const templateById: TemplateByIdFunction = (
  templateId: string,
): WorkflowTemplate => {
  const template: WorkflowTemplate | null = getWorkflowTemplate(templateId);

  if (!template) {
    throw new Error(`Workflow template "${templateId}" was not found.`);
  }

  return template;
};

type JiraTemplatesFunction = () => Array<WorkflowTemplate>;

const jiraTemplates: JiraTemplatesFunction = (): Array<WorkflowTemplate> => {
  return getWorkflowTemplatesByCategory(WorkflowTemplateCategory.Jira);
};

type TemplateIdsFunction = (
  templates: Array<WorkflowTemplate>,
) => Array<string>;

const idsOf: TemplateIdsFunction = (
  templates: Array<WorkflowTemplate>,
): Array<string> => {
  return templates.map((template: WorkflowTemplate) => {
    return template.id;
  });
};

type VariableNamesFunction = (template: WorkflowTemplate) => Array<string>;

const variableNamesOf: VariableNamesFunction = (
  template: WorkflowTemplate,
): Array<string> => {
  return template.variables.map((variable: WorkflowTemplateVariable) => {
    return variable.name;
  });
};

type BuildJiraWorkflowFunction = (template: WorkflowTemplate) => Workflow;

/** A Jira workflow as the wizard creates it once every setting is filled. */
const buildJiraWorkflow: BuildJiraWorkflowFunction = (
  template: WorkflowTemplate,
): Workflow => {
  return buildWorkflowFromTemplate({
    name: template.workflowName,
    description: template.workflowDescription,
    projectId: projectId,
    template: template,
    values: filledValuesFor(template, ALL_JIRA_VALUES),
    generateId: generateId,
  });
};

type JiraGraphFunction = (
  template: WorkflowTemplate,
  known: Record<string, string>,
) => JSONObject;

/*
 * The graph the wizard builds for a Jira template from the settings in
 * `known`. Node ids count from one again on every build, so two builds can
 * differ only where the settings changed the graph.
 */
const jiraGraphWith: JiraGraphFunction = (
  template: WorkflowTemplate,
  known: Record<string, string>,
): JSONObject => {
  let built: number = 0;

  return buildWorkflowFromTemplate({
    name: template.workflowName,
    description: template.workflowDescription,
    projectId: projectId,
    template: template,
    values: filledValuesFor(template, known),
    generateId: (): string => {
      built++;
      return `node-${built}`;
    },
  }).graph as JSONObject;
};

interface BuiltNode {
  componentId: string;
  args: JSONObject;
}

type BuiltNodesFunction = (workflow: Workflow) => Array<BuiltNode>;

const builtNodesOf: BuiltNodesFunction = (
  workflow: Workflow,
): Array<BuiltNode> => {
  return ((workflow.graph as JSONObject)["nodes"] as Array<JSONObject>).map(
    (node: JSONObject): BuiltNode => {
      const data: JSONObject = node["data"] as JSONObject;

      return {
        componentId: data["id"] as string,
        args: data["arguments"] as JSONObject,
      };
    },
  );
};

interface TemplateSpecNode {
  componentId: string;
  args?: JSONObject | undefined;
}

type SpecNodesFunction = (templateId: string) => Array<TemplateSpecNode>;

/** The nodes exactly as the template defines them, before anything is built. */
const specNodesOf: SpecNodesFunction = (
  templateId: string,
): Array<TemplateSpecNode> => {
  const spec: { nodes: Array<TemplateSpecNode> } | null = getTemplateGraphSpec(
    templateId,
  ) as unknown as { nodes: Array<TemplateSpecNode> } | null;

  if (!spec) {
    throw new Error(`Workflow template "${templateId}" has no graph.`);
  }

  return spec.nodes;
};

type ReferencedVariablesFunction = (workflow: Workflow) => Array<string>;

/** Every variable a built graph refers to, anywhere in it, sorted. */
const referencedVariablesOf: ReferencedVariablesFunction = (
  workflow: Workflow,
): Array<string> => {
  const pattern: RegExp = /\{\{local\.variables\.([^{}]+)\}\}/g;
  const serialized: string = JSON.stringify(workflow.graph);
  const names: Array<string> = [];

  let match: RegExpExecArray | null = pattern.exec(serialized);

  while (match) {
    const name: string = match[1] as string;

    if (!names.includes(name)) {
      names.push(name);
    }

    match = pattern.exec(serialized);
  }

  return names.sort();
};

type IsSecretFunction = (row: WorkflowVariable) => unknown;

// What a built row says for isSecret.
const isSecretOf: IsSecretFunction = (row: WorkflowVariable): unknown => {
  return row.isSecret;
};

type BuildJiraRowsFunction = (
  template: WorkflowTemplate,
  values?: Record<string, string>,
) => Array<WorkflowVariable>;

const buildJiraRows: BuildJiraRowsFunction = (
  template: WorkflowTemplate,
  values?: Record<string, string>,
): Array<WorkflowVariable> => {
  return buildWorkflowVariables({
    template: template,
    values: values || filledValuesFor(template, ALL_JIRA_VALUES),
    workflowId: workflowId,
    projectId: projectId,
  });
};

interface RowSummary {
  name: string | undefined;
  content: string | undefined;
  isSecret: unknown;
  description: string | undefined;
}

type SummarizeRowsFunction = (
  rows: Array<WorkflowVariable>,
) => Array<RowSummary>;

/** What the wizard writes for each row, in the order it writes them. */
const summarizeRows: SummarizeRowsFunction = (
  rows: Array<WorkflowVariable>,
): Array<RowSummary> => {
  return rows.map((row: WorkflowVariable): RowSummary => {
    return {
      name: row.name,
      content: row.content,
      isSecret: isSecretOf(row),
      description: row.description,
    };
  });
};

type RowIdentitiesFunction = (
  rows: Array<WorkflowVariable>,
) => Array<JSONObject>;

/** What each row is and holds, leaving out the help text that explains it. */
const rowIdentitiesOf: RowIdentitiesFunction = (
  rows: Array<WorkflowVariable>,
): Array<JSONObject> => {
  return summarizeRows(rows).map((summary: RowSummary): JSONObject => {
    return {
      name: summary.name,
      content: summary.content,
      isSecret: summary.isSecret as boolean,
    };
  });
};

type TemplateTextFunction = (template: WorkflowTemplate) => Array<string>;

/*
 * What a template says about itself, on its card and in the workflow it
 * creates. Settings' help text is left out: the issue-type setting shared by
 * both kinds rightly offers Jira's own "Incident" issue type as an example.
 */
const textOf: TemplateTextFunction = (
  template: WorkflowTemplate,
): Array<string> => {
  return [
    template.name,
    template.description,
    template.teaches,
    template.workflowName,
    template.workflowDescription,
  ];
};

describe("Jira templates", () => {
  test("the Jira category holds the nineteen Jira templates, the incident ones first", () => {
    expect(idsOf(jiraTemplates())).toEqual(JIRA_TEMPLATE_IDS);
    expect(JIRA_TEMPLATE_IDS).toHaveLength(19);
  });

  /*
   * Workflow names are unique within a project, compared without regard to
   * case. The alert versions exist so a team can run them beside the incident
   * ones, and a suggested name shared by the two would make whichever was
   * created second fail on its name.
   */
  test("every template suggests a workflow name no other template does", () => {
    const seen: Record<string, string> = {};

    for (const template of getWorkflowTemplates()) {
      const key: string = template.workflowName.trim().toLowerCase();

      expect({
        template: template.id,
        sameNameAs: seen[key],
      }).toEqual({ template: template.id, sameNameAs: undefined });

      seen[key] = template.id;
    }
  });

  /*
   * The precondition for everything below. With no optional settings there is
   * never an unfilled reference, so the wizard never has anything to strip
   * from a Jira graph.
   */
  test("every setting a Jira template asks for is required", () => {
    for (const template of jiraTemplates()) {
      for (const variable of template.variables) {
        expect({
          template: template.id,
          variable: variable.name,
          required: variable.required,
        }).toEqual({
          template: template.id,
          variable: variable.name,
          required: true,
        });
      }
    }
  });

  /*
   * isSecret decides two things: the field is masked in the wizard, and the
   * stored value is scrubbed from run logs. The token is a reusable Jira
   * credential, so it is secret wherever it is asked for. The site and API
   * URLs and the project key are not, and masking them would only hide typos.
   */
  test("the API token is secret in every Jira template, and nothing else is", () => {
    for (const template of jiraTemplates()) {
      for (const variable of template.variables) {
        expect({
          template: template.id,
          variable: variable.name,
          isSecret: variable.isSecret,
        }).toEqual({
          template: template.id,
          variable: variable.name,
          isSecret: variable.name === JIRA_TOKEN_VARIABLE,
        });
      }
    }
  });

  /*
   * Both directions fail quietly. A setting the graph never refers to asks
   * someone for a credential that is then stored for nothing; a reference
   * with no setting behind it has no row to resolve to, so it is sent to Jira
   * as literal braces.
   */
  test("each Jira template asks for exactly the settings its graph refers to", () => {
    for (const template of jiraTemplates()) {
      expect({
        template: template.id,
        referenced: referencedVariablesOf(buildJiraWorkflow(template)),
      }).toEqual({
        template: template.id,
        referenced: variableNamesOf(template).sort(),
      });
    }
  });

  describe("buildWorkflowFromTemplate", () => {
    test("every step that calls Jira sends that same Authorization header", () => {
      for (const template of jiraTemplates()) {
        const calls: Array<BuiltNode> = builtNodesOf(
          buildJiraWorkflow(template),
        ).filter((node: BuiltNode) => {
          return (
            node.args["url"] !== undefined ||
            node.args["request-headers"] !== undefined
          );
        });

        expect({
          template: template.id,
          callsJira: calls.length > 0,
        }).toEqual({
          template: template.id,
          callsJira: !JIRA_WEBHOOK_ONLY_TEMPLATE_IDS.includes(template.id),
        });

        for (const call of calls) {
          expect({
            template: template.id,
            component: call.componentId,
            headers: call.args["request-headers"],
          }).toEqual({
            template: template.id,
            component: call.componentId,
            headers: JIRA_AUTHORIZATION_HEADERS,
          });
        }
      }
    });

    /*
     * request-headers is marked sensitive, so the whole argument is kept out
     * of the run log. Anywhere else — a URL, a body, a log line, a script's
     * arguments — the resolved token would be sent or recorded without that
     * protection.
     */
    test("the token is referenced nowhere but the Authorization header", () => {
      for (const template of jiraTemplates()) {
        for (const node of builtNodesOf(buildJiraWorkflow(template))) {
          for (const argumentId of Object.keys(node.args)) {
            if (argumentId === "request-headers") {
              continue;
            }

            expect({
              template: template.id,
              component: node.componentId,
              argument: argumentId,
              mentionsToken: JSON.stringify(node.args[argumentId]).includes(
                JIRA_TOKEN_VARIABLE,
              ),
            }).toEqual({
              template: template.id,
              component: node.componentId,
              argument: argumentId,
              mentionsToken: false,
            });
          }
        }
      }
    });

    /*
     * The stripping pass only fires for a blank optional setting, and Jira has
     * none, so every argument — the object-valued ones included, which that
     * pass never looks inside — reaches the saved graph unchanged.
     */
    test("nothing is stripped: every argument arrives as the template wrote it", () => {
      for (const template of jiraTemplates()) {
        const built: Array<BuiltNode> = builtNodesOf(
          buildJiraWorkflow(template),
        );
        const spec: Array<TemplateSpecNode> = specNodesOf(template.id);

        expect({
          template: template.id,
          components: built.map((node: BuiltNode) => {
            return node.componentId;
          }),
        }).toEqual({
          template: template.id,
          components: spec.map((node: TemplateSpecNode) => {
            return node.componentId;
          }),
        });

        for (const specNode of spec) {
          const builtNode: BuiltNode | undefined = built.find(
            (node: BuiltNode) => {
              return node.componentId === specNode.componentId;
            },
          );

          expect({
            template: template.id,
            component: specNode.componentId,
            args: builtNode?.args,
          }).toEqual({
            template: template.id,
            component: specNode.componentId,
            args: specNode.args || {},
          });
        }
      }
    });

    /*
     * What was typed goes into the workflow's variables, and the graph only
     * refers to them, so the graph is the same whatever was typed. Comparing
     * the whole graphs built from two different sets of settings also catches
     * a value that reached the graph in another form, such as only its host,
     * which a search for the typed text would miss.
     */
    test("what was typed never reaches the graph", () => {
      for (const template of jiraTemplates()) {
        expect({
          template: template.id,
          graph: jiraGraphWith(template, OTHER_JIRA_VALUES),
        }).toEqual({
          template: template.id,
          graph: jiraGraphWith(template, ALL_JIRA_VALUES),
        });
      }
    });

    /*
     * Filled-in settings are no reason to switch it on. The create-issue
     * template would file an issue for the very next incident or alert, and a
     * webhook template has not been registered in Jira yet at this point.
     */
    test("a Jira workflow is created switched off, even with every setting filled", () => {
      for (const template of jiraTemplates()) {
        expect({
          template: template.id,
          isEnabled: buildJiraWorkflow(template).isEnabled,
        }).toEqual({ template: template.id, isEnabled: false });
      }
    });
  });

  describe("buildWorkflowVariables", () => {
    /*
     * The help text says where each value comes from, and it goes on the row
     * so it is still there when someone opens the variable a year later. It
     * has to fit the LongText column or the API refuses the row.
     */
    test("each row carries the template's own help text, short enough for its column", () => {
      for (const template of jiraTemplates()) {
        for (const row of buildJiraRows(template)) {
          const variable: WorkflowTemplateVariable | undefined =
            template.variables.find((candidate: WorkflowTemplateVariable) => {
              return candidate.name === row.name;
            });

          expect({
            template: template.id,
            variable: row.name,
            description: row.description,
            fits: (row.description || "").length <= ColumnLength.LongText,
          }).toEqual({
            template: template.id,
            variable: row.name,
            description: variable?.description,
            fits: true,
          });
        }
      }
    });
  });

  /*
   * An action item and its issue find each other by the item's link: the
   * first template writes it, and the second looks for it. Written any other
   * way than it is looked for, no item would ever close, and no run would
   * say so.
   */
  describe("the action item templates", () => {
    type StepFunction = (templateId: string, componentId: string) => JSONObject;

    const argsOf: StepFunction = (
      templateId: string,
      componentId: string,
    ): JSONObject => {
      const node: BuiltNode | undefined = builtNodesOf(
        buildJiraWorkflow(templateById(templateId)),
      ).find((candidate: BuiltNode) => {
        return candidate.componentId === componentId;
      });

      if (!node) {
        throw new Error(`${templateId} has no step ${componentId}.`);
      }

      return node.args;
    };

    type ScriptFunction = (
      templateId: string,
      componentId: string,
    ) => (args: JSONObject) => JSONObject;

    /*
     * A step's script, as a workflow runs it: a function's body, handed its
     * arguments. The server's own tests run it in the sandbox it ships with
     * (rust/crates/ou-workflow/tests/integration/template_runs.rs).
     */
    const scriptOf: ScriptFunction = (
      templateId: string,
      componentId: string,
    ): ((args: JSONObject) => JSONObject) => {
      // eslint-disable-next-line no-new-func
      return new Function(
        "args",
        argsOf(templateId, componentId)["code"] as string,
      ) as (args: JSONObject) => JSONObject;
    };

    const prepare: (actionItem: JSONObject) => JSONObject = (
      actionItem: JSONObject,
    ): JSONObject => {
      return scriptOf(
        ACTION_ITEM_ISSUE_TEMPLATE_ID,
        "prepare-issue-1",
      )({
        jiraSiteUrl: `${JIRA_SITE_URL_VALUE}/`,
        oneuptimeUrl: "https://oneuptime.com/",
        actionItem: JSON.stringify(actionItem),
      });
    };

    const readEvent: (issue: JSONObject) => JSONObject = (
      issue: JSONObject,
    ): JSONObject => {
      return scriptOf(
        ACTION_ITEM_DONE_TEMPLATE_ID,
        "read-event-1",
      )({
        jiraSiteUrl: JIRA_SITE_URL_VALUE,
        payload: JSON.stringify({
          webhookEvent: "jira:issue_updated",
          issue: { key: "OPS-7", fields: issue },
          changelog: { items: [{ field: "status", fieldId: "status" }] },
        }),
      });
    };

    const DONE: JSONObject = {
      name: "Done",
      statusCategory: { key: "done" },
    };

    test("the link one writes is the link the other looks for", () => {
      const site: string = prepare({ title: "Raise the pool" })[
        "jiraSite"
      ] as string;
      const written: string = (
        argsOf(ACTION_ITEM_ISSUE_TEMPLATE_ID, "save-link-1")[
          "data"
        ] as JSONObject
      )["link"] as string;

      expect(
        written
          .replace(
            "{{local.components.prepare-issue-1.returnValues.returnValue.jiraSite}}",
            site,
          )
          .replace(
            "{{local.components.create-issue-1.returnValues.response-body.key}}",
            "OPS-7",
          ),
      ).toBe(readEvent({ status: DONE })["link"]);
      expect(readEvent({ status: DONE })["link"]).toBe(
        `${JIRA_SITE_URL_VALUE}/browse/OPS-7`,
      );
      expect(
        argsOf(ACTION_ITEM_DONE_TEMPLATE_ID, "close-action-items-1")["query"],
      ).toEqual({
        link: "{{local.components.read-event-1.returnValues.returnValue.link}}",
        // One somebody closed already stays as they closed it.
        status: PostmortemActionItemStatus.Open,
      });
    });

    test("the issue is linked, so no template declares an incident for it", () => {
      const body: JSONObject = JSON.parse(
        argsOf(ACTION_ITEM_ISSUE_TEMPLATE_ID, "create-issue-1")[
          "request-body"
        ] as string,
      ) as JSONObject;

      expect((body["fields"] as JSONObject)["labels"]).toEqual([
        JIRA_LINK_LABEL,
      ]);
    });

    test("an action item that has a link gets no second issue", () => {
      expect(
        prepare({
          title: "Raise the pool",
          link: { _type: "URL", value: "https://tracker.example.com/OPS-1" },
        }),
      ).toEqual({
        proceed: false,
        reason:
          "The action item has a link already, so no issue was created: https://tracker.example.com/OPS-1",
      });
    });

    /*
     * A due date is kept as the start of its day where it was picked, which
     * is the day before in UTC for half the world.
     */
    test.each([
      ["Honolulu", "2027-01-15T10:00:00.000Z"],
      ["London", "2027-01-15T00:00:00.000Z"],
      ["Kolkata", "2027-01-14T18:30:00.000Z"],
      ["Auckland", "2027-01-14T11:00:00.000Z"],
    ])(
      "a due date picked in %s is the same day in Jira",
      (_city: string, dueDate: string) => {
        expect(
          prepare({
            title: "Raise the pool",
            dueDate: { _type: "DateTime", value: dueDate },
          })["description"],
        ).toContain("Due: 2027-01-15");
      },
    );

    test.each([
      ["Done", { status: DONE }, PostmortemActionItemStatus.Done],
      [
        "Done, resolved as Fixed",
        { status: DONE, resolution: { name: "Fixed" } },
        PostmortemActionItemStatus.Done,
      ],
      [
        "Done, resolved as Won't Do",
        { status: DONE, resolution: { name: "Won't Do" } },
        PostmortemActionItemStatus.WontDo,
      ],
      [
        "Cancelled",
        { status: { ...DONE, name: "Cancelled" } },
        PostmortemActionItemStatus.WontDo,
      ],
    ])(
      "an issue that is %s closes its action items the same way",
      (
        _moved: string,
        issue: JSONObject,
        status: PostmortemActionItemStatus,
      ) => {
        expect(readEvent(issue)).toEqual({
          proceed: true,
          link: `${JIRA_SITE_URL_VALUE}/browse/OPS-7`,
          status: status,
        });
      },
    );

    test("an issue that is not done closes nothing", () => {
      expect(
        readEvent({
          status: {
            name: "In Progress",
            statusCategory: { key: "indeterminate" },
          },
        }),
      ).toEqual({
        proceed: false,
        reason:
          "Jira issue OPS-7 moved to In Progress, which is not a Done status.",
      });
    });
  });

  describe.each(JIRA_KINDS)("the $noun templates", (kind: JiraKind) => {
    const createIssueTemplateId: string = kind.templateIds
      .createIssue as string;

    /*
     * Search matches on this text, so an alert template that mentioned
     * incidents would turn up when someone looked for the incident ones, and
     * its card would describe the wrong record.
     */
    /*
     * The one deliberate exception: the template that creates a record from
     * a new Jira issue warns about running it beside the other kind's, since
     * two webhooks that match the same issue would make it both. That sentence
     * is pinned exactly and taken out before the check.
     */
    const overlapWarning: string = ` If you also create ${kind.otherNoun}s from Jira, give the two webhooks JQL filters that never match the same issue, or each issue becomes both.`;

    test(`the create-from-Jira template warns about the ${kind.otherNoun} version`, () => {
      expect(
        templateById(kind.templateIds.createFromIssue as string)
          .workflowDescription,
      ).toContain(overlapWarning);
    });

    test(`every one names the ${kind.noun} and never the ${kind.otherNoun}`, () => {
      for (const templateId of templateIdsOf(kind)) {
        const text: Array<string> = textOf(templateById(templateId)).map(
          (line: string) => {
            return line.split(overlapWarning).join("");
          },
        );

        expect({
          template: templateId,
          namesItsRecord: templateId.includes(kind.noun),
          mentionsTheOtherRecord: [templateId, ...text].some((line: string) => {
            return line.toLowerCase().includes(kind.otherNoun);
          }),
        }).toEqual({
          template: templateId,
          namesItsRecord: true,
          mentionsTheOtherRecord: false,
        });
      }
    });

    describe("validateTemplateVariableValues", () => {
      test("the create-issue template demands all five of its settings", () => {
        const template: WorkflowTemplate = templateById(createIssueTemplateId);

        expect(variableNamesOf(template)).toEqual(
          JIRA_CREATE_ISSUE_VARIABLE_NAMES,
        );

        const expected: Record<string, string> = {};

        for (const variable of template.variables) {
          expected[variable.name] = `${variable.title} is required.`;
        }

        expect(validateTemplateVariableValues(template, {})).toEqual(expected);
        expect(Object.keys(expected)).toHaveLength(5);
      });

      test("the create-issue template is satisfied once all five are filled", () => {
        const template: WorkflowTemplate = templateById(createIssueTemplateId);

        expect(
          validateTemplateVariableValues(
            template,
            filledValuesFor(template, JIRA_VALUES),
          ),
        ).toEqual({});
      });

      /* There is no partial Jira setup: each setting on its own blocks the create. */
      test("leaving out any one setting blocks the create-issue template", () => {
        const template: WorkflowTemplate = templateById(createIssueTemplateId);

        for (const name of JIRA_CREATE_ISSUE_VARIABLE_NAMES) {
          const values: Record<string, string> = filledValuesFor(
            template,
            JIRA_VALUES,
          );

          delete values[name];

          expect({
            missing: name,
            errors: Object.keys(
              validateTemplateVariableValues(template, values),
            ),
          }).toEqual({ missing: name, errors: [name] });
        }
      });

      /*
       * The token comes out of a pipe into base64, which ends its output with
       * a line break. Pasting only that is not a token.
       */
      test("a token that is only a line break counts as missing", () => {
        const template: WorkflowTemplate = templateById(createIssueTemplateId);

        expect(
          Object.keys(
            validateTemplateVariableValues(template, {
              ...filledValuesFor(template, JIRA_VALUES),
              jiraBasicAuthToken: " \n",
            }),
          ),
        ).toEqual([JIRA_TOKEN_VARIABLE]);
      });

      test("the status template demands nothing, and the issue-changes template only the Jira Site URL", () => {
        const [statusId, changesId] = templateIdsOf(
          kind,
          JIRA_WEBHOOK_ONLY_ROLES,
        ) as [string, string];
        const status: WorkflowTemplate = templateById(statusId);
        const changes: WorkflowTemplate = templateById(changesId);

        expect({
          toFill: templateVariablesToFill(status),
          errors: validateTemplateVariableValues(status, {}),
        }).toEqual({ toFill: [], errors: {} });

        expect(variableNamesOf(changes)).toEqual(["jiraSiteUrl"]);
        expect(validateTemplateVariableValues(changes, {})).toEqual({
          jiraSiteUrl: "Jira Site URL is required.",
        });
        expect(
          validateTemplateVariableValues(changes, {
            jiraSiteUrl: JIRA_SITE_URL_VALUE,
          }),
        ).toEqual({});
      });

      /*
       * A link built on the Jira Site URL goes to that site and nowhere
       * else, so the wizard takes a site's address only - refusing it here,
       * where it is typed, says what to type, and nothing is created.
       */
      test.each([
        ["a page of Jira Cloud", "https://acme.atlassian.net/jira/your-work"],
        ["an issue's page", "https://acme.atlassian.net/browse/OPS-17"],
        [
          "a page of Jira Data Center",
          "https://jira.example.com/secure/Dashboard.jspa",
        ],
        [
          "the API gateway's address",
          "https://api.atlassian.com/ex/jira/7a3c1b2e-cloud-id",
        ],
        ["no scheme", "acme.atlassian.net"],
        ["a query", "https://acme.atlassian.net/?next=/browse"],
        [
          "a user name and a password",
          "https://user:secret@acme.atlassian.net",
        ],
        ["markup after the host", "https://a.example)<img src=x>"],
        ["a space in the host", "https://acme .atlassian.net"],
        ["another scheme", "javascript:alert(1)"],
      ])(
        "a Jira Site URL that is %s is refused, saying what to type instead",
        (_case: string, typed: string) => {
          for (const role of [
            "createFromIssue",
            "commentToNote",
            "issueChangesToNote",
          ] as Array<JiraTemplateRole>) {
            const template: WorkflowTemplate = templateById(
              kind.templateIds[role] as string,
            );

            expect(
              validateTemplateVariableValues(template, {
                ...filledValuesFor(template, ALL_JIRA_VALUES),
                jiraSiteUrl: typed,
              }),
            ).toEqual({ jiraSiteUrl: JIRA_SITE_URL_MESSAGE });
          }
        },
      );

      test.each([
        ["Jira Cloud", "https://acme.atlassian.net"],
        ["Jira Cloud, with a slash at the end", "https://acme.atlassian.net/"],
        ["Jira Data Center on a port", "https://jira.example.com:8443"],
        ["Jira Data Center under a context path", "https://example.com/jira"],
        ["an address on a port", "http://10.0.0.5:8080"],
        ["spaces around it, which are trimmed", "  https://example.com/jira  "],
        ["a scheme in capitals", "HTTPS://acme.atlassian.net"],
      ])("a Jira Site URL of %s is taken", (_case: string, typed: string) => {
        const template: WorkflowTemplate = templateById(
          kind.templateIds.commentToNote as string,
        );

        expect(
          validateTemplateVariableValues(template, {
            ...filledValuesFor(template, ALL_JIRA_VALUES),
            jiraSiteUrl: typed,
          }),
        ).toEqual({});
      });
    });

    describe("buildWorkflowFromTemplate", () => {
      /*
       * request-headers is an object, not a string. The runtime substitutes
       * inside it with JSON escaping and hands the object back, so the
       * reference has to reach the saved graph exactly as the template wrote
       * it.
       */
      test("the token reference survives inside the object-valued request-headers", () => {
        const workflow: Workflow = buildJiraWorkflow(
          templateById(createIssueTemplateId),
        );

        expect(
          argumentsOfComponent(workflow.graph as JSONObject, "create-issue-1")[
            "request-headers"
          ],
        ).toEqual(JIRA_AUTHORIZATION_HEADERS);
      });

      /*
       * The builder edits the graph after it is created. An object-valued
       * argument is exactly what a shallow copy would share with the shipped
       * template, so an edit to one workflow's headers would turn up in every
       * workflow made from it afterwards.
       */
      test("editing one Jira workflow's headers does not reach the next one", () => {
        const template: WorkflowTemplate = templateById(createIssueTemplateId);

        const headers: JSONObject = argumentsOfComponent(
          buildJiraWorkflow(template).graph as JSONObject,
          "create-issue-1",
        )["request-headers"] as JSONObject;

        headers["Authorization"] = "Basic edited-in-the-builder";
        headers["X-Atlassian-Token"] = "no-check";

        expect(
          argumentsOfComponent(
            buildJiraWorkflow(template).graph as JSONObject,
            "create-issue-1",
          )["request-headers"],
        ).toEqual(JIRA_AUTHORIZATION_HEADERS);
      });
    });

    describe("buildWorkflowVariables", () => {
      test("the create-issue template writes one row per setting, in the order the wizard asks", () => {
        const rows: Array<WorkflowVariable> = buildJiraRows(
          templateById(createIssueTemplateId),
        );

        expect(
          rows.map((row: WorkflowVariable) => {
            return row.name;
          }),
        ).toEqual(JIRA_CREATE_ISSUE_VARIABLE_NAMES);

        for (const row of rows) {
          expect(row.workflowId).toBe(workflowId);
          expect(row.projectId).toBe(projectId);
        }
      });

      test("only the API token row is secret", () => {
        const rows: Array<WorkflowVariable> = buildJiraRows(
          templateById(createIssueTemplateId),
        );

        const byName: Record<string, unknown> = {};

        for (const row of rows) {
          byName[row.name as string] = isSecretOf(row);
        }

        expect(byName).toEqual({
          jiraBaseUrl: false,
          jiraBasicAuthToken: true,
          jiraProjectKey: false,
          jiraIssueType: false,
          oneuptimeUrl: false,
        });
      });

      /*
       * base64 ends its output with a line break, and a stray space in the
       * API URL lands in the middle of every request URL built from it.
       * Either one surviving into the row breaks every call the workflow
       * makes.
       */
      test("what was typed is trimmed, including the line break base64 leaves", () => {
        const rows: Array<WorkflowVariable> = buildJiraRows(
          templateById(createIssueTemplateId),
          {
            jiraBaseUrl: "  https://acme.atlassian.net  ",
            jiraBasicAuthToken: `${JIRA_VALUES[JIRA_TOKEN_VARIABLE]}\n`,
            jiraProjectKey: " OPS",
            jiraIssueType: "Task ",
            oneuptimeUrl: "\thttps://oneuptime.com\r\n",
          },
        );

        const contentByName: Record<string, string | undefined> = {};

        for (const row of rows) {
          contentByName[row.name as string] = row.content;
        }

        expect(contentByName).toEqual(JIRA_VALUES);
      });

      /*
       * The link back from the issue is the only setting that is about the
       * record, so its help text is the only one that says which record it
       * is. Someone configuring the alert version should not be told the
       * issue links back to an incident.
       */
      test(`the OneUptime URL row says the issue links back to the ${kind.noun}`, () => {
        const row: WorkflowVariable | undefined = buildJiraRows(
          templateById(createIssueTemplateId),
        ).find((candidate: WorkflowVariable) => {
          return candidate.name === ONEUPTIME_URL_VARIABLE;
        });

        expect(row?.description).toContain(
          `link the Jira issue back to the ${kind.noun}`,
        );
        expect(row?.description).not.toContain(kind.otherNoun);
      });

      test("the other OneUptime -> Jira templates write the API URL and the secret token", () => {
        const templateIds: Array<string> = templateIdsOf(
          kind,
          JIRA_API_ONLY_ROLES,
        );

        expect(templateIds.length).toBeGreaterThan(0);

        for (const templateId of templateIds) {
          const rows: Array<WorkflowVariable> = buildJiraRows(
            templateById(templateId),
          );

          expect({
            template: templateId,
            rows: rows.map((row: WorkflowVariable) => {
              return {
                name: row.name,
                content: row.content,
                isSecret: isSecretOf(row),
              };
            }),
          }).toEqual({
            template: templateId,
            rows: [
              {
                name: "jiraBaseUrl",
                content: JIRA_VALUES["jiraBaseUrl"],
                isSecret: false,
              },
              {
                name: JIRA_TOKEN_VARIABLE,
                content: JIRA_VALUES[JIRA_TOKEN_VARIABLE],
                isSecret: true,
              },
            ],
          });
        }
      });

      test("the templates that link the issue and call Jira write the Jira Site URL, the API URL and the secret token", () => {
        const templateIds: Array<string> = templateIdsOf(
          kind,
          JIRA_LINKING_AND_CALLING_ROLES,
        );

        expect(templateIds).toHaveLength(2);

        for (const templateId of templateIds) {
          expect({
            template: templateId,
            rows: buildJiraRows(templateById(templateId)).map(
              (row: WorkflowVariable) => {
                return {
                  name: row.name,
                  content: row.content,
                  isSecret: isSecretOf(row),
                };
              },
            ),
          }).toEqual({
            template: templateId,
            rows: [
              {
                name: "jiraSiteUrl",
                content: JIRA_SITE_URL_VALUE,
                isSecret: false,
              },
              {
                name: "jiraBaseUrl",
                content: JIRA_VALUES["jiraBaseUrl"],
                isSecret: false,
              },
              {
                name: JIRA_TOKEN_VARIABLE,
                content: JIRA_VALUES[JIRA_TOKEN_VARIABLE],
                isSecret: true,
              },
            ],
          });
        }
      });

      test("the status template writes no rows, and the issue-changes template only the Jira Site URL", () => {
        const [statusId, changesId] = templateIdsOf(
          kind,
          JIRA_WEBHOOK_ONLY_ROLES,
        ) as [string, string];

        expect(buildJiraRows(templateById(statusId))).toEqual([]);
        expect(
          buildJiraRows(templateById(changesId)).map(
            (row: WorkflowVariable) => {
              return [row.name, row.content, isSecretOf(row)];
            },
          ),
        ).toEqual([["jiraSiteUrl", JIRA_SITE_URL_VALUE, false]]);
      });

      /*
       * Saved trimmed, as every setting is, and with the slash a browser's
       * address bar ends a site with: the scripts drop it when they link.
       */
      test("the Jira Site URL row is saved as typed, trimmed, with the help text that says what it is", () => {
        const template: WorkflowTemplate = templateById(
          kind.templateIds.issueChangesToNote as string,
        );
        const rows: Array<WorkflowVariable> = buildJiraRows(template, {
          jiraSiteUrl: " https://example.com/jira/\n",
        });
        const row: WorkflowVariable = rows[0] as WorkflowVariable;

        expect(rows).toHaveLength(1);
        expect(row.name).toBe("jiraSiteUrl");
        expect(row.content).toBe("https://example.com/jira/");
        expect(isSecretOf(row)).toBe(false);
        expect(row.description).toBe(
          (template.variables[0] as WorkflowTemplateVariable).description,
        );
        expect(row.description).toContain("The address you open Jira at");
      });

      /*
       * The scripts that link the issue are handed the site by reference,
       * never by value: the value lives in the variable row alone, where it
       * can be changed without editing the workflow.
       */
      test("each script that links the issue is handed the Jira Site URL by reference", () => {
        for (const [role, scriptId] of [
          ["createFromIssue", `prepare-${kind.noun}-1`],
          ["commentToNote", "read-comment-1"],
          ["issueChangesToNote", "read-changes-1"],
        ] as Array<[JiraTemplateRole, string]>) {
          const workflow: Workflow = buildJiraWorkflow(
            templateById(kind.templateIds[role] as string),
          );
          const given: JSONObject = JSON.parse(
            argumentsOfComponent(workflow.graph as JSONObject, scriptId)[
              "arguments"
            ] as string,
          ) as JSONObject;

          expect({ role, site: given["jiraSiteUrl"] }).toEqual({
            role,
            site: "{{local.variables.jiraSiteUrl}}",
          });
        }
      });
    });
  });

  describe("the alert templates beside the incident ones", () => {
    /*
     * An alert has no public notes: there is nothing on an alert for that
     * template to copy, so the alert set is one shorter.
     */
    test("only incidents have a public-note template", () => {
      expect(
        templateIdsOf(INCIDENT_JIRA_KIND, ["publicNoteToComment"]),
      ).toEqual(["jira-comment-from-incident-public-note"]);
      expect(templateIdsOf(ALERT_JIRA_KIND)).toHaveLength(8);
      expect(
        idsOf(jiraTemplates()).filter((templateId: string) => {
          return templateId.includes("public-note");
        }),
      ).toEqual(["jira-comment-from-incident-public-note"]);
      expect(getWorkflowTemplate("jira-comment-from-alert-public-note")).toBe(
        null,
      );
    });

    /*
     * Someone taking both sets types the same Jira site and token twice, and
     * each workflow gets its own rows. They must come out identical — same
     * names, same secret flags — or the alert set would store its token in
     * the clear, or under a name its graph does not refer to.
     */
    test("each alert template writes the same rows as its incident counterpart", () => {
      for (const role of JIRA_TEMPLATE_ROLES) {
        const incidentTemplateId: string | null =
          INCIDENT_JIRA_KIND.templateIds[role];
        const alertTemplateId: string | null =
          ALERT_JIRA_KIND.templateIds[role];

        if (!incidentTemplateId || !alertTemplateId) {
          continue;
        }

        expect({
          role: role,
          rows: rowIdentitiesOf(buildJiraRows(templateById(alertTemplateId))),
        }).toEqual({
          role: role,
          rows: rowIdentitiesOf(
            buildJiraRows(templateById(incidentTemplateId)),
          ),
        });
      }
    });

    /*
     * The help text differs in exactly one place: the OneUptime URL names the
     * record the issue links back to. Every other setting is the same shared
     * definition, word for word.
     */
    test("the create-issue rows differ from the incident's only in which record the link goes back to", () => {
      const incidentRows: Array<RowSummary> = summarizeRows(
        buildJiraRows(
          templateById(INCIDENT_JIRA_KIND.templateIds.createIssue as string),
        ),
      );
      const alertRows: Array<RowSummary> = summarizeRows(
        buildJiraRows(
          templateById(ALERT_JIRA_KIND.templateIds.createIssue as string),
        ),
      );

      expect(alertRows).toEqual(
        incidentRows.map((row: RowSummary): RowSummary => {
          if (row.name !== ONEUPTIME_URL_VARIABLE) {
            return row;
          }

          return {
            ...row,
            description: (row.description || "").replace(
              "back to the incident",
              "back to the alert",
            ),
          };
        }),
      );
      expect(alertRows).not.toEqual(incidentRows);
    });
  });
});

/* --------------------------- Dynamics 365 --------------------------- */

/*
 * The Dynamics 365 templates are the first to sign in with an OAuth 2.0
 * variable the wizard builds itself. Three of the values typed for them — the
 * tenant, the client ID and the client secret — become that variable's
 * settings and nothing else: no row of their own, nothing in the graph. And
 * every field has a format the wizard checks before anything is created,
 * because a Dynamics 365 URL pasted with its /api/data/v9.2 tail, or a
 * secret's ID pasted for its value, is not an error anywhere until a run.
 */
describe("Dynamics 365 templates", () => {
  const DYNAMICS_VALUES: Record<string, string> = {
    dynamicsUrl: "https://acme.crm.dynamics.com",
    dynamicsTenantId: "72f988bf-86f1-41af-91ab-2d7cd011db47",
    dynamicsClientId: "9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f",
    dynamicsClientSecret: "Abc8Q~kJ2xLm9.Qr3StUvWxYz0123456789ab-CdE",
    dynamicsLinkColumn: "new_oneuptimelink",
    dynamicsCustomer: "4f7e6c3a-1b2d-4e5f-8a9b-0c1d2e3f4a5b",
    oneuptimeUrl: "https://oneuptime.com",
  };

  const SETTING_ONLY: Array<string> = [
    "dynamicsTenantId",
    "dynamicsClientId",
    "dynamicsClientSecret",
  ];

  const dynamicsTemplates: Array<WorkflowTemplate> =
    getWorkflowTemplatesByCategory(WorkflowTemplateCategory.Dynamics365);

  const createCaseTemplate: WorkflowTemplate = getWorkflowTemplate(
    "dynamics-create-case-for-incident",
  ) as WorkflowTemplate;

  type ValuesForFunction = (
    template: WorkflowTemplate,
    overrides?: Record<string, string>,
  ) => Record<string, string>;

  const valuesFor: ValuesForFunction = (
    template: WorkflowTemplate,
    overrides?: Record<string, string>,
  ): Record<string, string> => {
    const values: Record<string, string> = {};

    for (const variable of template.variables) {
      values[variable.name] = DYNAMICS_VALUES[variable.name] as string;
    }

    return { ...values, ...(overrides || {}) };
  };

  type RowsForFunction = (
    template: WorkflowTemplate,
    overrides?: Record<string, string>,
  ) => Array<WorkflowVariable>;

  const rowsFor: RowsForFunction = (
    template: WorkflowTemplate,
    overrides?: Record<string, string>,
  ): Array<WorkflowVariable> => {
    return buildWorkflowVariables({
      template: template,
      values: valuesFor(template, overrides),
      workflowId: workflowId,
      projectId: projectId,
    });
  };

  test("there are thirteen, and every one signs in with an OAuth 2.0 variable", () => {
    expect(dynamicsTemplates).toHaveLength(13);

    for (const template of dynamicsTemplates) {
      expect(
        (template.oauth2Variables || []).map(
          (variable: { name: string }): string => {
            return variable.name;
          },
        ),
      ).toEqual(["dynamicsAccessToken"]);
    }
  });

  describe("validateTemplateVariableValues", () => {
    test("what someone setting Dynamics 365 up types is accepted", () => {
      for (const template of dynamicsTemplates) {
        expect({
          template: template.id,
          errors: validateTemplateVariableValues(template, valuesFor(template)),
        }).toEqual({ template: template.id, errors: {} });
      }
    });

    test("every setting but the Configuration Item Column is required", () => {
      const errors: Record<string, string> = validateTemplateVariableValues(
        createCaseTemplate,
        {},
      );

      expect(Object.keys(errors).sort()).toEqual(
        createCaseTemplate.variables
          .map((variable: WorkflowTemplateVariable): string => {
            return variable.name;
          })
          .filter((name: string): boolean => {
            return name !== "dynamicsConfigurationItemColumn";
          })
          .sort(),
      );
      expect(errors["dynamicsClientSecret"]).toBe(
        "Client Secret Value is required.",
      );
    });

    test.each([
      [
        "dynamicsUrl",
        "https://acme.crm.dynamics.com/api/data/v9.2/",
        "Enter only the environment's address, such as https://yourorg.crm.dynamics.com: with https://, and without /api/data/v9.2 or a slash at the end.",
      ],
      [
        "dynamicsUrl",
        "https://acme.crm.dynamics.com/",
        "Enter only the environment's address, such as https://yourorg.crm.dynamics.com: with https://, and without /api/data/v9.2 or a slash at the end.",
      ],
      [
        "dynamicsUrl",
        "acme.crm.dynamics.com",
        "Enter only the environment's address, such as https://yourorg.crm.dynamics.com: with https://, and without /api/data/v9.2 or a slash at the end.",
      ],
      [
        "dynamicsTenantId",
        "Contoso",
        "Enter the Directory (tenant) ID from the app registration's Overview page: a GUID such as 72f988bf-86f1-41af-91ab-2d7cd011db47, or your tenant's domain.",
      ],
      [
        "dynamicsClientId",
        "OneUptime Integration",
        "Enter the Application (client) ID from the app registration's Overview page: a GUID such as 9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f.",
      ],
      [
        "dynamicsClientSecret",
        "0d9c8b7a-6f5e-4d3c-8b2a-1f0e9d8c7b6a",
        "That is the secret's ID. Paste the secret's Value instead, from the Value column under Certificates & secrets.",
      ],
      [
        "dynamicsLinkColumn",
        "OneUptime Link",
        "Enter the column's logical name, in lower case and with its prefix, such as new_oneuptimelink. Its display name will not work.",
      ],
      [
        "dynamicsCustomer",
        "Contoso Pharmaceuticals",
        "Enter the account's id, such as 4f7e6c3a-1b2d-4e5f-8a9b-0c1d2e3f4a5b, or contacts(<id>) to file new cases against a contact.",
      ],
      [
        "dynamicsConfigurationItemColumn",
        "Configuration Item",
        "Enter the column's logical name, in lower case and with its prefix, such as new_configurationitem. Its display name will not work.",
      ],
    ])(
      "%s of %j is refused, and the field says what to type instead",
      (name: string, value: string, message: string) => {
        const errors: Record<string, string> = validateTemplateVariableValues(
          createCaseTemplate,
          valuesFor(createCaseTemplate, { [name]: value }),
        );

        expect(errors).toEqual({ [name]: message });
      },
    );

    test("a value is checked as it will be saved, without the spaces around it", () => {
      expect(
        validateTemplateVariableValues(
          createCaseTemplate,
          valuesFor(createCaseTemplate, {
            dynamicsUrl: "  https://acme.crm.dynamics.com \n",
            dynamicsLinkColumn: " new_oneuptimelink ",
          }),
        ),
      ).toEqual({});
    });

    test("a missing value says it is required, not that it has the wrong shape", () => {
      expect(
        validateTemplateVariableValues(
          createCaseTemplate,
          valuesFor(createCaseTemplate, { dynamicsUrl: "   " }),
        ),
      ).toEqual({ dynamicsUrl: "Dynamics 365 Environment URL is required." });
    });

    test("checking the same good value again still passes: no format keeps state", () => {
      for (let attempt: number = 0; attempt < 3; attempt++) {
        expect(
          validateTemplateVariableValues(
            createCaseTemplate,
            valuesFor(createCaseTemplate),
          ),
        ).toEqual({});
      }
    });
  });

  describe("buildWorkflowVariables", () => {
    test("the create-case template writes its four static rows, then the OAuth 2.0 one", () => {
      expect(
        rowsFor(createCaseTemplate).map((row: WorkflowVariable): string => {
          return row.name as string;
        }),
      ).toEqual([
        "dynamicsUrl",
        "dynamicsLinkColumn",
        "dynamicsCustomer",
        "oneuptimeUrl",
        "dynamicsAccessToken",
      ]);
    });

    test("a Configuration Item Column filled in is one more static row", () => {
      expect(
        rowsFor(createCaseTemplate, {
          dynamicsConfigurationItemColumn: "new_configurationitem",
        }).map((row: WorkflowVariable): string => {
          return `${row.name}=${row.content || ""}`;
        }),
      ).toContain("dynamicsConfigurationItemColumn=new_configurationitem");
    });

    test("every other Dynamics 365 template writes the environment, the link column and the OAuth 2.0 row", () => {
      for (const template of dynamicsTemplates) {
        if (template.id.startsWith("dynamics-create-case-for-")) {
          continue;
        }

        expect({
          template: template.id,
          rows: rowsFor(template).map((row: WorkflowVariable): string => {
            return row.name as string;
          }),
        }).toEqual({
          template: template.id,
          rows: ["dynamicsUrl", "dynamicsLinkColumn", "dynamicsAccessToken"],
        });
      }
    });

    test("the OAuth 2.0 row is the Microsoft Entra ID client credentials variable, filled in", () => {
      const oauth: WorkflowVariable = rowsFor(createCaseTemplate).find(
        (row: WorkflowVariable) => {
          return row.name === "dynamicsAccessToken";
        },
      ) as WorkflowVariable;

      expect(oauth.variableType).toBe(WorkflowVariableType.OAuth2);
      expect(oauth.oauthGrantType).toBe(OAuth2GrantType.ClientCredentials);
      expect(oauth.oauthClientAuthenticationMethod).toBe(
        OAuth2ClientAuthenticationMethod.RequestBody,
      );
      expect(oauth.oauthTokenUrl).toBe(
        "https://login.microsoftonline.com/72f988bf-86f1-41af-91ab-2d7cd011db47/oauth2/v2.0/token",
      );
      expect(oauth.oauthClientId).toBe("9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f");
      expect(oauth.oauthClientSecret).toBe(
        "Abc8Q~kJ2xLm9.Qr3StUvWxYz0123456789ab-CdE",
      );
      expect(oauth.oauthScope).toBe("https://acme.crm.dynamics.com/.default");
      expect(oauth.content).toBeUndefined();
      expect(oauth.workflowId).toBe(workflowId);
      expect(oauth.projectId).toBe(projectId);
      expect((oauth as unknown as { isSecret?: unknown }).isSecret).toBe(true);
      expect(oauth.description).toContain("Microsoft Entra ID");
    });

    test("the settings are filled in from trimmed values", () => {
      const oauth: WorkflowVariable = rowsFor(createCaseTemplate, {
        dynamicsTenantId: "  contoso.onmicrosoft.com ",
        dynamicsClientId: "\t9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f\n",
        dynamicsClientSecret: " Abc8Q~secret ",
        dynamicsUrl: " https://acme.crm4.dynamics.com ",
      }).find((row: WorkflowVariable) => {
        return row.name === "dynamicsAccessToken";
      }) as WorkflowVariable;

      expect(oauth.oauthTokenUrl).toBe(
        "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/token",
      );
      expect(oauth.oauthClientId).toBe("9f2c1d44-7a3b-4c5d-8e6f-0a1b2c3d4e5f");
      expect(oauth.oauthClientSecret).toBe("Abc8Q~secret");
      expect(oauth.oauthScope).toBe("https://acme.crm4.dynamics.com/.default");
    });

    test("the tenant, client ID and secret get no row of their own, and are in no static row", () => {
      for (const template of dynamicsTemplates) {
        const rows: Array<WorkflowVariable> = rowsFor(template);

        for (const row of rows) {
          expect(SETTING_ONLY).not.toContain(row.name);

          if (row.variableType === WorkflowVariableType.OAuth2) {
            continue;
          }

          for (const name of SETTING_ONLY) {
            expect(row.content).not.toContain(DYNAMICS_VALUES[name]);
          }
        }
      }
    });

    test("only the OAuth 2.0 row is secret: the static rows hold nothing that needs hiding", () => {
      for (const row of rowsFor(createCaseTemplate)) {
        expect({
          name: row.name,
          isSecret: (row as unknown as { isSecret?: boolean }).isSecret,
        }).toEqual({
          name: row.name,
          isSecret: row.name === "dynamicsAccessToken",
        });
      }
    });

    test("the OAuth 2.0 row fits the columns it is written to", () => {
      const oauth: WorkflowVariable = rowsFor(createCaseTemplate).find(
        (row: WorkflowVariable) => {
          return row.name === "dynamicsAccessToken";
        },
      ) as WorkflowVariable;

      expect((oauth.name as string).length).toBeLessThanOrEqual(
        ColumnLength.ShortText,
      );
      expect((oauth.description as string).length).toBeLessThanOrEqual(
        ColumnLength.LongText,
      );
      expect((oauth.oauthClientId as string).length).toBeLessThanOrEqual(
        ColumnLength.LongText,
      );
    });
  });

  describe("buildWorkflowFromTemplate", () => {
    test("nothing typed reaches the graph: it only ever refers to the rows", () => {
      for (const template of dynamicsTemplates) {
        const workflow: Workflow = buildWorkflowFromTemplate({
          name: "Dynamics 365",
          description: "",
          projectId: projectId,
          template: template,
          values: valuesFor(template),
          generateId: generateId,
        });
        const serialized: string = JSON.stringify(workflow.graph);

        for (const name of SETTING_ONLY) {
          expect(serialized).not.toContain(DYNAMICS_VALUES[name] as string);
          expect(serialized).not.toContain(`{{local.variables.${name}}}`);
        }

        expect(serialized).toContain("{{local.variables.dynamicsAccessToken}}");
        expect(workflow.isEnabled).toBe(false);
      }
    });

    // Left blank, the Configuration Item Column is written as empty text (emptyWhenBlank).
    test("with every setting filled in, nothing is stripped: every argument arrives as the template wrote it", () => {
      for (const template of dynamicsTemplates) {
        const workflow: Workflow = buildWorkflowFromTemplate({
          name: "Dynamics 365",
          description: "",
          projectId: projectId,
          template: template,
          values: valuesFor(template, {
            dynamicsConfigurationItemColumn: "new_configurationitem",
          }),
          generateId: generateId,
        });
        const graphSpec: { nodes: Array<{ args?: JSONObject | undefined }> } =
          getTemplateGraphSpec(template.id) as unknown as {
            nodes: Array<{ args?: JSONObject | undefined }>;
          };

        expect(
          ((workflow.graph as JSONObject)["nodes"] as Array<JSONObject>).map(
            (node: JSONObject): JSONObject => {
              return (node["data"] as JSONObject)["arguments"] as JSONObject;
            },
          ),
        ).toEqual(
          graphSpec.nodes.map((node: { args?: JSONObject | undefined }) => {
            return node.args || {};
          }),
        );
      }
    });
  });
});

/*
 * Who a paging template pages, asked in the wizard. A template that pages
 * people names each Page step it asks about (whoToPage); the Configure step
 * asks with the people picker for the kind of record the step pages, and
 * the workflow is built with who was picked - so it opens in the Builder
 * with no error on the step, where it used to wait with one.
 */
describe("who a paging template pages", () => {
  const POLICY: string = "dddddddd-0000-4000-8000-000000000001";
  const TEAM: string = "7eae0000-0000-4000-8000-000000000001";

  type PagingTemplateFunction = (templateId: string) => WorkflowTemplate;

  const pagingTemplate: PagingTemplateFunction = (
    templateId: string,
  ): WorkflowTemplate => {
    return getWorkflowTemplate(templateId) as WorkflowTemplate;
  };

  type ArgumentsOfFunction = (
    workflow: Workflow,
    componentId: string,
  ) => JSONObject | null;

  const argumentsOf: ArgumentsOfFunction = (
    workflow: Workflow,
    componentId: string,
  ): JSONObject | null => {
    const node: JSONObject | undefined = (
      (workflow.graph as JSONObject)["nodes"] as Array<JSONObject>
    ).find((candidate: JSONObject): boolean => {
      return (candidate["data"] as JSONObject)["id"] === componentId;
    });

    return node
      ? ((node["data"] as JSONObject)["arguments"] as JSONObject)
      : null;
  };

  test("each Page step's question lists the kind of record the step pages", () => {
    expect(
      getWhoToPageQuestions(pagingTemplate("incident-severity-page")).map(
        (question: WhoToPageQuestion): [string, PeoplePickerKind, boolean] => {
          return [question.componentId, question.kind, question.required];
        },
      ),
    ).toEqual([
      ["page-on-call-policy-1", PeoplePickerKind.OnCallPolicy, true],
      ["page-team-1", PeoplePickerKind.Team, true],
    ]);
    expect(
      getWhoToPageQuestions(pagingTemplate("incident-critical-page-on-call"))[0]
        ?.kind,
    ).toBe(PeoplePickerKind.OnCallSchedule);
    expect(
      getWhoToPageQuestions(pagingTemplate("webhook-page-users"))[0]?.kind,
    ).toBe(PeoplePickerKind.User);
  });

  test("a template that pages nobody, or none at all, asks nothing", () => {
    expect(getWhoToPageQuestions(slackTemplate)).toEqual([]);
    expect(getWhoToPageQuestions(null)).toEqual([]);
  });

  test("every paging template's question finds its Page step", () => {
    for (const template of getWorkflowTemplates()) {
      expect(() => {
        return getWhoToPageQuestions(template);
      }).not.toThrow();
    }
  });

  test("a required question with nobody picked is an error; an optional one is not", () => {
    expect(
      validateWhoToPage(pagingTemplate("incident-severity-page"), {
        "page-on-call-policy-1": [POLICY],
      }),
    ).toEqual({ "page-team-1": WHO_TO_PAGE_REQUIRED_MESSAGE });
    expect(
      validateWhoToPage(pagingTemplate("incident-severity-page"), {
        "page-on-call-policy-1": [POLICY],
        "page-team-1": [TEAM],
      }),
    ).toEqual({});
    expect(
      validateWhoToPage(
        pagingTemplate("zabbix-declare-incident-from-problem"),
        {},
      ),
    ).toEqual({});
    expect(WHO_TO_PAGE_REQUIRED_MESSAGE).toBe("Pick who to page.");
  });

  test("the workflow is built with who was picked, in each Page step's own setting", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "Page by severity",
      description: "",
      projectId: projectId,
      template: pagingTemplate("incident-severity-page"),
      values: {},
      whoToPage: {
        "page-on-call-policy-1": [POLICY],
        "page-team-1": [TEAM],
      },
      generateId: generateId,
    });

    expect(
      argumentsOf(workflow, "page-on-call-policy-1")?.["on-call-policies"],
    ).toEqual([POLICY]);
    expect(argumentsOf(workflow, "page-team-1")?.["teams"]).toEqual([TEAM]);
  });

  test("picking nobody where nobody may be leaves the Page step out, with the check in front of it", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "Zabbix problems to incidents",
      description: "",
      projectId: projectId,
      template: pagingTemplate("zabbix-declare-incident-from-problem"),
      values: { zabbixUrl: "https://zabbix.example.com" },
      whoToPage: {},
      generateId: generateId,
    });

    expect(argumentsOf(workflow, "page-on-call-policy-1")).toBeNull();
    expect(argumentsOf(workflow, "if-page-1")).toBeNull();
    expect(
      ((workflow.graph as JSONObject)["edges"] as Array<JSONObject>).length,
    ).toBe(2);
  });

  test("only ids are taken from a pick", () => {
    const workflow: Workflow = buildWorkflowFromTemplate({
      name: "Page people",
      description: "",
      projectId: projectId,
      template: pagingTemplate("webhook-page-users"),
      values: {},
      whoToPage: {
        "page-users-1": [
          "{{local.variables.someone}}",
          "not an id",
          "10000000-0000-4000-8000-000000000001",
        ],
      },
      generateId: generateId,
    });

    expect(argumentsOf(workflow, "page-users-1")?.["users"]).toEqual([
      "10000000-0000-4000-8000-000000000001",
    ]);
  });
});
