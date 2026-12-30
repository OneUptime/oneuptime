import Label from "../../../../Models/DatabaseModels/Label";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import NetworkSiteAssignmentRule from "../../../../Models/DatabaseModels/NetworkSiteAssignmentRule";
import StatusPageMonitorRule from "../../../../Models/DatabaseModels/StatusPageMonitorRule";
import RuleBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/RuleBaseModel";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import { RuleCriteriaOperator } from "../../../../Types/Rules/RuleCriteria";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import type { ModelField } from "../../../../UI/Components/Forms/ModelForm";
import type Filter from "../../../../UI/Components/ModelFilter/Filter";
import type Column from "../../../../UI/Components/ModelTable/Column";
import ruleCriteriaTable from "../../../../UI/Components/RuleCriteria/LazyRuleCriteriaTable";
import {
  getRuleCriteriaTableConfiguration,
  type RuleCriteriaTableConfiguration,
} from "../../../../UI/Components/RuleCriteria/RuleCriteriaModelTable";
import {
  getRuleCriteriaHelpSectionBody,
  getRuleCriteriaTableHelpContent,
  replaceRuleCriteriaHelpMarkdown,
  RULE_CRITERIA_HELP_SECTION_BODY,
  type RuleCriteriaTableHelpContent,
} from "../../../../UI/Components/RuleCriteria/RuleCriteriaTableHelp";
import {
  getRuleCriteriaSummaryText,
  RULE_CRITERIA_SUMMARY_MATCHES_NOTHING,
} from "../../../../UI/Components/RuleCriteria/RuleCriteriaSummary";
import {
  getLabelRuleHelpMarkdown,
  getOwnerRuleHelpMarkdown,
} from "../../../../../App/FeatureSet/Dashboard/src/Utils/Help/ResourceRuleHelp";
import IncidentOnCallRule from "../../../../Models/DatabaseModels/IncidentOnCallRule";
import HostLabelRule from "../../../../Models/DatabaseModels/HostLabelRule";
import RunbookRule from "../../../../Models/DatabaseModels/RunbookRule";
import { RuleCriteriaSubject } from "../../../../Types/Rules/RuleCriteriaSubject";
import FieldType from "../../../../UI/Components/Types/FieldType";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

class ExampleRule extends RuleBaseModel {
  public name?: string;
  public monitorLabels?: Array<Label>;
  public monitorNamePattern?: string;
}

const FORM_FIELDS: Array<ModelField<ExampleRule>> = [
  {
    field: { name: true },
    title: "Name",
    stepId: "basic-info",
    fieldType: FormFieldSchemaType.Text,
  },
  {
    field: { monitorLabels: true },
    title: "Monitor Labels",
    stepId: "match-criteria",
    fieldType: FormFieldSchemaType.MultiSelectDropdown,
  },
  {
    field: { monitorNamePattern: true },
    title: "Monitor Name",
    stepId: "match-criteria",
    fieldType: FormFieldSchemaType.Text,
  },
];

const COLUMNS: Array<Column<ExampleRule>> = [
  { field: { name: true }, title: "Name", type: FieldType.Text },
  {
    field: { monitorLabels: true },
    title: "Monitor Labels",
    type: FieldType.EntityArray,
  },
  {
    field: { monitorNamePattern: true },
    title: "Monitor Name Pattern",
    type: FieldType.Text,
  },
];

const FILTERS: Array<Filter<ExampleRule>> = [
  { field: { name: true }, title: "Name", type: FieldType.Text },
  {
    field: { monitorNamePattern: true },
    title: "Monitor Name Pattern",
    type: FieldType.Text,
  },
];

const DASHBOARD_SOURCE_ROOT: string = path.join(
  __dirname,
  "../../../../../App/FeatureSet/Dashboard/src",
);

function listTypescriptReactFiles(directoryPath: string): Array<string> {
  const result: Array<string> = [];

  for (const entry of fs.readdirSync(directoryPath, {
    withFileTypes: true,
  })) {
    const entryPath: string = path.join(directoryPath, entry.name);

    if (entry.isDirectory()) {
      result.push(...listTypescriptReactFiles(entryPath));
    } else if (entry.name.endsWith(".tsx")) {
      result.push(entryPath);
    }
  }

  return result;
}

function extractMatchCriteriaHelpMarkdown(source: string): Array<string> {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    "RuleTable.tsx",
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
  const result: Array<string> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isNoSubstitutionTemplateLiteral(node) ||
      ts.isTemplateExpression(node)
    ) {
      const markdown: string = node.getText(sourceFile).slice(1, -1);

      if (
        markdown.match(/^#{2,4} Match Criteria(?: \(Filtering\))?$/m) !== null
      ) {
        result.push(markdown);
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);
  return result;
}

/*
 * The help a resource's label and owner rule pages write with the shared
 * helpers (Dashboard Utils/Help/ResourceRuleHelp, #8889): one document per
 * call, each with the Match Criteria topic the table rewrites.
 */
const SHARED_RULE_HELP_CALL: RegExp =
  /\b(getLabelRuleHelpMarkdown|getOwnerRuleHelpMarkdown)\(\{/g;

function getSharedRuleHelpMarkdown(source: string): Array<string> {
  return Array.from(source.matchAll(SHARED_RULE_HELP_CALL)).map(
    (match: RegExpMatchArray): string => {
      const nouns: { singular: string; plural: string } = {
        singular: "resource",
        plural: "resources",
      };

      return match[1] === "getLabelRuleHelpMarkdown"
        ? getLabelRuleHelpMarkdown({ nouns: nouns })
        : getOwnerRuleHelpMarkdown({ nouns: nouns });
    },
  );
}

describe("rule criteria table integration", () => {
  test("replaces stale legacy match columns and filters with one summary", () => {
    const configuration: RuleCriteriaTableConfiguration<ExampleRule> =
      getRuleCriteriaTableConfiguration({
        model: new ExampleRule(),
        formFields: FORM_FIELDS,
        columns: COLUMNS,
        filters: FILTERS,
        selectMoreFields: { name: true },
      });

    expect(
      configuration.columns.map((column: Column<ExampleRule>) => {
        return column.title;
      }),
    ).toEqual(["Name", "Match Criteria"]);
    expect(
      configuration.filters.map((filter: Filter<ExampleRule>) => {
        return filter.title;
      }),
    ).toEqual(["Name"]);
    expect(configuration.selectMoreFields).toMatchObject({
      criteria: true,
      monitorLabels: true,
      monitorNamePattern: true,
      name: true,
    });
  });

  test("summarizes configured All and Any criteria without exposing relation ids", () => {
    const rule: ExampleRule = new ExampleRule();
    rule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.Any,
      filters: [
        {
          field: "monitorLabels",
          operator: RuleCriteriaOperator.HasAnyOf,
          value: ["label-a", "label-b"],
        },
        {
          field: "monitorNamePattern",
          operator: RuleCriteriaOperator.Contains,
          value: "api",
        },
      ],
    };

    expect(
      getRuleCriteriaSummaryText({ fields: FORM_FIELDS, item: rule }),
    ).toBe(
      "Match any: Monitor Labels has any of 2 selected values; Monitor Name contains “api”",
    );

    rule.criteria.filterCondition = FilterCondition.All;
    expect(
      getRuleCriteriaSummaryText({ fields: FORM_FIELDS, item: rule }),
    ).toContain("Match all:");
  });

  test("summarizes legacy rows and safely labels empty or malformed criteria", () => {
    const legacyRule: ExampleRule = new ExampleRule();
    legacyRule.monitorNamePattern = "^api";

    // One condition is simply the condition: All or Any only from two.
    expect(
      getRuleCriteriaSummaryText({ fields: FORM_FIELDS, item: legacyRule }),
    ).toBe("Monitor Name matches pattern “^api”");

    // A rule no model names: the form's own answer without a noun.
    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS,
        item: new ExampleRule(),
      }),
    ).toBe("Everything");

    const malformedRule: ExampleRule = new ExampleRule();
    malformedRule.criteria = { broken: true } as never;
    expect(
      getRuleCriteriaSummaryText({ fields: FORM_FIELDS, item: malformedRule }),
    ).toBe("Invalid match criteria");
  });

  test("leaves non-rule table configuration untouched", () => {
    const helpContent: RuleCriteriaTableHelpContent = {
      title: "Monitor help",
      markdown: "### Match Criteria\n\nMonitor-specific content.",
    };
    const configuration: RuleCriteriaTableConfiguration<Monitor> =
      getRuleCriteriaTableConfiguration({
        model: new Monitor(),
        formFields: FORM_FIELDS as never,
        columns: COLUMNS as never,
        filters: FILTERS as never,
      });

    expect(configuration.columns).toBe(COLUMNS);
    expect(configuration.filters).toBe(FILTERS);
    expect(
      getRuleCriteriaTableHelpContent({
        model: new Monitor(),
        formFields: FORM_FIELDS as never,
        helpContent,
      }),
    ).toBe(helpContent);
  });

  test("replaces only the stale match section and preserves other help sections", () => {
    const helpContent: RuleCriteriaTableHelpContent = {
      title: "Example rule help",
      description: "How this rule works",
      markdown: `
### How This Rule Works

The overview stays here.

### Match Criteria

A rule matches only when **all** criteria pass.

- **Labels** — any selected label.
- **Name Pattern** — regex only.

### Action

The action stays here.
`,
    };
    const shown: RuleCriteriaTableHelpContent | undefined =
      getRuleCriteriaTableHelpContent({
        model: new ExampleRule(),
        formFields: FORM_FIELDS,
        helpContent,
      });

    expect(shown).toEqual({
      title: helpContent.title,
      description: helpContent.description,
      markdown: expect.stringContaining(
        getRuleCriteriaHelpSectionBody({
          fields: FORM_FIELDS.filter((field: ModelField<ExampleRule>) => {
            return field.stepId === "match-criteria";
          }),
        }),
      ),
    });
    expect(shown?.markdown).toContain("The overview stays here.");
    expect(shown?.markdown).toContain("### Action\n\nThe action stays here.");
    expect(shown?.markdown).not.toContain("all** criteria pass");
    expect(shown?.markdown).not.toContain("regex only");
  });

  test("preserves grouping help while replacing its nested filtering section", () => {
    const markdown: string = `
### Match Criteria vs Group By

The comparison stays here.

#### Match Criteria (Filtering)

An alert must pass ALL specified criteria.

#### Group By (Partitioning)

The grouping explanation stays here.

### More Details

More details stay here.
`;
    const transformed: string = replaceRuleCriteriaHelpMarkdown(markdown);

    expect(transformed).toContain("### Match Criteria vs Group By");
    expect(transformed).toContain("The comparison stays here.");
    expect(transformed).toContain(
      "#### Match Criteria (Filtering)\n\n" + RULE_CRITERIA_HELP_SECTION_BODY,
    );
    expect(transformed).toContain(
      "#### Group By (Partitioning)\n\nThe grouping explanation stays here.",
    );
    expect(transformed).toContain(
      "### More Details\n\nMore details stay here.",
    );
    expect(transformed).not.toContain("must pass ALL");
  });

  test("normalizes every static rule help document through the shared behavior", () => {
    /*
     * A form with a Match Criteria step: written on the page, or the shared
     * Match step of the label and owner rule forms (Dashboard Utils/Form/
     * ResourceRuleForm) and of the on-call, privacy, SLA, reminder and
     * runbook rule forms (Utils/Form/EventRuleForm).
     */
    const matchCriteriaForm: RegExp =
      /id\s*:\s*["']match-criteria["']|formSteps=\{get(?:Label|Owner|OnCall|Privacy|Sla|Reminder|Runbook)RuleFormSteps</;
    const staticRuleFormFiles: Array<string> = listTypescriptReactFiles(
      DASHBOARD_SOURCE_ROOT,
    ).filter((filePath: string): boolean => {
      return (
        fs.readFileSync(filePath, "utf8").match(matchCriteriaForm) !== null
      );
    });
    const helpFormFiles: Array<string> = staticRuleFormFiles.filter(
      (filePath: string): boolean => {
        return (
          fs.readFileSync(filePath, "utf8").match(/helpContent=\{\{/) !== null
        );
      },
    );
    const helpMarkdown: Array<string> = helpFormFiles.flatMap(
      (filePath: string): Array<string> => {
        const source: string = fs.readFileSync(filePath, "utf8");

        return [
          ...extractMatchCriteriaHelpMarkdown(source),
          ...getSharedRuleHelpMarkdown(source),
        ];
      },
    );

    /*
     * The AI rules forms (investigation rules and auto remediation rules made
     * one: Match, Investigate, Fix - for incidents and alerts, and for each
     * telemetry lane in TelemetryAiRulesTable) have no help panel, nor has
     * the postmortem rules form (Match, then Draft) (81, with the alert
     * incident rules: Match, then Incident, and a help panel whose Match
     * Criteria section is the shared one, and OpenStack's and Data
     * Observability's label and owner rules; 82 with the network naming
     * rules, whose help has the shared Match Criteria section too). Data
     * Security's label and owner rules for data stores, the cloud ones -
     * Cloud's and App Platforms' - and RUM's and Serverless's had no help
     * panel either, until #8889 gave them the shared one: 76. 77 since Data
     * Observability's Owner Rules page lists pipeline owner rules beside its
     * table ones (#6548), with the shared owner rule help. 83 with Data
     * Security's AI rules (Data Security -> AI), which, as the other AI rules
     * forms, have no help panel; 84 with the AI rules for savings (Cloud ->
     * Settings -> Savings AI Rules, #11010), which have none either; 86 with
     * XCP-ng pools' label and owner rules, with the shared help; 87 with the
     * status page monitor group rules (#13431), with it too.
     */
    expect(staticRuleFormFiles).toHaveLength(87);
    /*
     * 79 with XCP-ng pools' label and owner rules' shared help; 80 with the
     * status page monitor group rules'.
     */
    expect(helpFormFiles).toHaveLength(80);
    /*
     * 68, the five episode rule help texts that now have the heading too,
     * the alert incident rules', two for Data Observability's data assets,
     * and the network naming rules'; 78 with the alert episode owner rules',
     * which had none until every help became a lead and its topics (#8889),
     * and 88 with the ten rule pages that had no help; 89 with the pipeline
     * owner rules' shared help (#6548). Sixty of them are the resource label
     * and owner rules' shared help.
     */
    /*
     * 91 with XCP-ng pools' label and owner rules' shared help; 92 with the
     * status page monitor group rules'.
     */
    expect(helpMarkdown).toHaveLength(92);

    for (const markdown of helpMarkdown) {
      const transformed: string = replaceRuleCriteriaHelpMarkdown(markdown);

      expect(transformed).not.toBe(markdown);
      expect(transformed).toContain(RULE_CRITERIA_HELP_SECTION_BODY);
      expect(transformed).toContain("Match all (AND)");
      expect(transformed).toContain("Match any (OR)");
      expect(transformed).toContain("Has none of");
      expect(transformed).toContain("Does not match pattern");
    }
  });
});

describe("the help panel's Match Criteria section", () => {
  const LABELS_FIELD: ModelField<ExampleRule> = FORM_FIELDS[1]!;
  const NAME_FIELD: ModelField<ExampleRule> = FORM_FIELDS[2]!;
  const ADDRESS_FIELD: ModelField<ExampleRule> = {
    field: { subnetCidr: true } as never,
    title: "IP Address",
    stepId: "match-criteria",
    fieldType: FormFieldSchemaType.Text,
  };

  test("lists every kind of operator when it does not know the fields", () => {
    const body: string = getRuleCriteriaHelpSectionBody({});

    expect(body).toBe(RULE_CRITERIA_HELP_SECTION_BODY);
    for (const line of [
      "**Match all (AND)** — every condition must be true.",
      "**Match any (OR)** — at least one condition must be true.",
      "**Equality** — Equals or Does not equal.",
      "**Text** — Contains, Does not contain, Starts with or Ends with.",
      "**Patterns** — Matches pattern or Does not match pattern.",
      "**Address ranges** — Is in or Is not in",
      "**Lists** — Has any of, Has all of or Has none of the selected values.",
      // The choice, named as the form names it.
      "Choose what the rule applies to:",
      "**Everything** — the rule applies to every one, with no conditions to fill in. A new rule starts here.",
      "**Only what matches conditions** — add one or more conditions to narrow the rule down.",
      "With two or more conditions, choose how they are combined:",
    ]) {
      expect(body).toContain(line);
    }
    expect(body).not.toContain("applies to everything");
  });

  /*
   * Each answer says what it does for the rule, in the words of someone
   * setting one up: the first one that no condition is needed - the point
   * people missed - and the second what to do next. They said what the rule
   * stores ("the rule has no conditions").
   */
  test("says what each answer does, not what the rule stores", () => {
    const body: string = getRuleCriteriaHelpSectionBody({
      fields: [NAME_FIELD],
      subject: RuleCriteriaSubject.Hosts,
    });

    expect(body).toContain(
      "**All hosts** — the rule applies to every one, with no conditions to fill in.",
    );
    expect(body).toContain(
      "**Only hosts that match conditions** — add one or more conditions to narrow the rule down.",
    );
    expect(body).not.toContain("the rule has no conditions");
    expect(body).not.toContain("the rule has one or more conditions");
  });

  test("names the choice for the rule's records", () => {
    const body: string = getRuleCriteriaHelpSectionBody({
      fields: [NAME_FIELD],
      subject: RuleCriteriaSubject.Incidents,
    });

    expect(body).toContain(
      "**All incidents** — the rule applies to every one, with no conditions to fill in. A new rule starts here.",
    );
    expect(body).toContain(
      "**Only incidents that match conditions** — add one or more conditions to narrow the rule down.",
    );
    expect(body).not.toContain("**Everything**");
  });

  test("only names the operators the page's fields offer", () => {
    const listsOnly: string = getRuleCriteriaHelpSectionBody({
      fields: [LABELS_FIELD],
    });
    expect(listsOnly).toContain("**Lists**");
    expect(listsOnly).not.toContain("**Text**");
    expect(listsOnly).not.toContain("**Patterns**");
    expect(listsOnly).not.toContain("**Equality**");
    expect(listsOnly).not.toContain("**Address ranges**");

    const textAndLists: string = getRuleCriteriaHelpSectionBody({
      fields: [LABELS_FIELD, NAME_FIELD],
    });
    expect(textAndLists).toContain("**Text**");
    expect(textAndLists).toContain("**Patterns**");
    expect(textAndLists).toContain("**Equality**");
    expect(textAndLists).not.toContain("**Address ranges**");

    const addressOnly: string = getRuleCriteriaHelpSectionBody({
      fields: [ADDRESS_FIELD],
    });
    expect(addressOnly).toContain("**Address ranges**");
    expect(addressOnly).not.toContain("**Patterns**");
    expect(addressOnly).not.toContain("**Text**");
  });

  test("says a rule needs a condition when its kind matches nothing without one", () => {
    const body: string = getRuleCriteriaHelpSectionBody({
      fields: [NAME_FIELD],
      requiresCondition: true,
    });

    expect(body).toContain("needs at least one condition");
    expect(body).not.toContain("applies to everything");
    // No "All ..." to choose: the rule needs a condition.
    expect(body).not.toContain("Choose what the rule applies to");
    expect(body).toContain(
      "Add one or more conditions, then choose how they are combined:",
    );
  });

  test("the table names its model's records in the section", () => {
    const shown: RuleCriteriaTableHelpContent | undefined =
      getRuleCriteriaTableHelpContent({
        model: new HostLabelRule(),
        formFields: FORM_FIELDS as never,
        helpContent: {
          title: "Host label rules",
          markdown: "### Match Criteria\n\nOld text.",
        },
      });

    expect(shown?.markdown).toContain("**All hosts**");
    expect(shown?.markdown).toContain("**Only hosts that match conditions**");
  });

  test("a table of several kinds of record names the ones it lists", async () => {
    const shown: RuleCriteriaTableHelpContent | undefined =
      getRuleCriteriaTableHelpContent({
        model: new RunbookRule(),
        formFields: FORM_FIELDS as never,
        subject: RuleCriteriaSubject.Alerts,
        helpContent: {
          title: "Runbook rules",
          markdown: "### Match Criteria\n\nOld text.",
        },
      });

    expect(shown?.markdown).toContain("**All alerts**");

    const configuration: RuleCriteriaTableConfiguration<RunbookRule> =
      getRuleCriteriaTableConfiguration({
        model: new RunbookRule(),
        formFields: FORM_FIELDS as never,
        columns: COLUMNS as never,
        filters: FILTERS as never,
        subject: RuleCriteriaSubject.Alerts,
      });
    const summaryColumn: Column<RunbookRule> | undefined =
      configuration.columns.find((column: Column<RunbookRule>): boolean => {
        return column.id === "rule-criteria";
      });
    const rule: RunbookRule = new RunbookRule();
    rule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.All,
      filters: [],
    };

    // What a rule's cell has loaded by the time its row can be exported.
    await ruleCriteriaTable.load();
    expect(summaryColumn?.getExportValue?.(rule)).toBe("All alerts");
  });

  test("the table writes the section for its own model and fields", () => {
    const shown: RuleCriteriaTableHelpContent | undefined =
      getRuleCriteriaTableHelpContent({
        model: new StatusPageMonitorRule(),
        formFields: FORM_FIELDS as never,
        helpContent: {
          title: "Monitor rules",
          markdown: "### Match Criteria\n\nOld text.\n\n### After\n\nKept.",
        },
      });

    expect(shown?.markdown).toContain("needs at least one condition");
    expect(shown?.markdown).not.toContain("Old text.");
    expect(shown?.markdown).toContain("### After\n\nKept.");
  });
});

describe("the rule summary", () => {
  test("says a rule with no conditions applies to all of its records, as its form's choice does", () => {
    const onCallRule: IncidentOnCallRule = new IncidentOnCallRule();
    onCallRule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.All,
      filters: [],
    };

    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS as never,
        item: onCallRule,
      }),
    ).toBe("All incidents");

    // A rule saved before conditions existed, with none of its old columns.
    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS as never,
        item: new HostLabelRule(),
      }),
    ).toBe("All hosts");

    // A table of several kinds of record says which.
    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS as never,
        item: new RunbookRule(),
        subject: RuleCriteriaSubject.ScheduledMaintenanceEvents,
      }),
    ).toBe("All maintenance events");
    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS as never,
        item: new RunbookRule(),
      }),
    ).toBe("Everything");
  });

  test("still lists the conditions of a rule that has some", () => {
    const onCallRule: IncidentOnCallRule = new IncidentOnCallRule();
    onCallRule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.All,
      filters: [
        {
          field: "monitorNamePattern",
          operator: RuleCriteriaOperator.Contains,
          value: "api",
        },
      ],
    };

    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS as never,
        item: onCallRule,
      }),
    ).toBe("Monitor Name contains “api”");
  });

  test("says a rule that needs a condition matches nothing without one", () => {
    expect(
      getRuleCriteriaSummaryText({
        fields: FORM_FIELDS as never,
        item: new StatusPageMonitorRule(),
      }),
    ).toBe(RULE_CRITERIA_SUMMARY_MATCHES_NOTHING);
  });

  test("names an address range condition with Is in", () => {
    const rule: NetworkSiteAssignmentRule = new NetworkSiteAssignmentRule();
    rule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.All,
      filters: [
        {
          field: "subnetCidr",
          operator: RuleCriteriaOperator.MatchesPattern,
          value: "10.42.7.0/24",
        },
        {
          field: "hostnamePattern",
          operator: RuleCriteriaOperator.StartsWith,
          value: "unit-1042",
        },
      ],
    };

    expect(
      getRuleCriteriaSummaryText({
        fields: [
          {
            field: { subnetCidr: true },
            title: "IP Address",
            stepId: "match-criteria",
            fieldType: FormFieldSchemaType.Text,
          },
          {
            field: { hostnamePattern: true },
            title: "Hostname",
            stepId: "match-criteria",
            fieldType: FormFieldSchemaType.Text,
          },
        ],
        item: rule,
      }),
    ).toBe(
      "Match all: IP Address is in “10.42.7.0/24”; Hostname starts with “unit-1042”",
    );
  });

  test("names a criterion without a title by its column, less Pattern", () => {
    const rule: ExampleRule = new ExampleRule();
    rule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.All,
      filters: [
        {
          field: "monitorNamePattern",
          operator: RuleCriteriaOperator.Contains,
          value: "api",
        },
      ],
    };

    expect(getRuleCriteriaSummaryText({ fields: [], item: rule })).toBe(
      "Monitor Name contains “api”",
    );
  });

  test("says Match all or Match any only once there are two conditions", () => {
    const rule: ExampleRule = new ExampleRule();
    rule.criteria = {
      schemaVersion: 1,
      filterCondition: FilterCondition.Any,
      filters: [
        {
          field: "monitorNamePattern",
          operator: RuleCriteriaOperator.Contains,
          value: "api",
        },
      ],
    };

    // One condition reads the same under Any as under All.
    expect(getRuleCriteriaSummaryText({ fields: [], item: rule })).toBe(
      "Monitor Name contains “api”",
    );

    rule.criteria.filterCondition = FilterCondition.All;
    expect(getRuleCriteriaSummaryText({ fields: [], item: rule })).toBe(
      "Monitor Name contains “api”",
    );

    rule.criteria.filters.push({
      field: "monitorNamePattern",
      operator: RuleCriteriaOperator.Contains,
      value: "web",
    });
    expect(getRuleCriteriaSummaryText({ fields: [], item: rule })).toBe(
      "Match all: Monitor Name contains “api”; Monitor Name contains “web”",
    );

    rule.criteria.filterCondition = FilterCondition.Any;
    expect(getRuleCriteriaSummaryText({ fields: [], item: rule })).toBe(
      "Match any: Monitor Name contains “api”; Monitor Name contains “web”",
    );
  });
});
