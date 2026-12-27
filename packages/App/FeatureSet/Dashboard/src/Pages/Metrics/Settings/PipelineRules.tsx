import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import {
  getAdvancedFormSection,
  normalizeFormValue,
} from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import MetricPipelineRule from "Common/Models/DatabaseModels/MetricPipelineRule";
import MetricPipelineRuleType from "Common/Types/Metrics/MetricPipelineRuleType";
import MetricPipelineRuleFilterCondition, {
  MetricPipelineRuleFilterConditionUtil,
} from "Common/Types/Metrics/MetricPipelineRuleFilterCondition";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import { isFilterConditionNeeded } from "Common/Types/Filter/FilterConditionUtil";
import MetricPipelineRuleFilters from "../../../Components/Metrics/PipelineRuleFilter/MetricPipelineRuleFilters";
import Service from "Common/Models/DatabaseModels/Service";
import ProjectUtil from "Common/UI/Utils/Project";
import Pill from "Common/UI/Components/Pill/Pill";
import { CardSelectOption } from "Common/UI/Components/CardSelect/CardSelect";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import {
  Blue500,
  Green500,
  Purple500,
  Cyan500,
  Orange500,
  Red500,
  Teal500,
  Indigo500,
  Gray500,
} from "Common/Types/BrandColors";
import NAMED_ATTRIBUTE_GUIDE from "../../../Components/Telemetry/NamedAttributeGuide";
import React, { FunctionComponent, ReactElement } from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

interface PillConfig {
  label: string;
  color: Color;
  icon: IconProp;
  tooltip: string;
}

const ruleTypeCardOptions: Array<CardSelectOption> = [
  {
    value: MetricPipelineRuleType.Filter,
    title: "Filter (allowlist)",
    description:
      "Keep only data points matching the criteria. Everything that does not match is dropped at ingest. Useful for strict allowlists.",
    icon: IconProp.Filter,
  },
  {
    value: MetricPipelineRuleType.Drop,
    title: "Drop",
    description:
      "Drop data points matching the criteria. Everything else passes through unchanged. Useful for silencing noisy metrics.",
    icon: IconProp.Trash,
  },
  {
    value: MetricPipelineRuleType.RenameMetric,
    title: "Rename Metric",
    description:
      "Rename the metric itself. Use this to standardize names across SDK versions or to align with your internal naming convention.",
    icon: IconProp.Edit,
  },
  {
    value: MetricPipelineRuleType.RenameAttribute,
    title: "Rename Attribute",
    description:
      "Rename an attribute key on matched rows (values are preserved). Useful for normalizing attribute naming between services.",
    icon: IconProp.Edit,
  },
  {
    value: MetricPipelineRuleType.AddAttribute,
    title: "Add Attribute",
    description:
      "Attach a new attribute (key = value) to matched rows. Great for tagging by environment, region, or ownership at ingest.",
    icon: IconProp.Add,
  },
  {
    value: MetricPipelineRuleType.RemoveAttribute,
    title: "Remove Attribute",
    description:
      "Delete an attribute from matched rows. Useful when an SDK emits a high-cardinality attribute you do not want stored.",
    icon: IconProp.Close,
  },
  {
    value: MetricPipelineRuleType.RedactAttribute,
    title: "Redact Attribute",
    description:
      "Replace an attribute's value with a redaction placeholder (default [REDACTED]). Keeps the key visible but hides sensitive data.",
    icon: IconProp.EyeSlash,
  },
  {
    value: MetricPipelineRuleType.Sample,
    title: "Sample",
    description:
      "Probabilistically keep a percentage of matched rows and drop the rest. Cuts volume on high-frequency metrics while keeping a representative sample.",
    icon: IconProp.Percent,
  },
];

const ruleTypeConfig: Record<string, PillConfig> = {
  [MetricPipelineRuleType.Filter]: {
    label: "Filter",
    color: Blue500,
    icon: IconProp.Filter,
    tooltip: "Keep only data points matching the match expression.",
  },
  [MetricPipelineRuleType.Drop]: {
    label: "Drop",
    color: Red500,
    icon: IconProp.Trash,
    tooltip: "Drop data points matching the match expression.",
  },
  [MetricPipelineRuleType.RenameMetric]: {
    label: "Rename Metric",
    color: Indigo500,
    icon: IconProp.Edit,
    tooltip: "Rename the metric (row.name).",
  },
  [MetricPipelineRuleType.RenameAttribute]: {
    label: "Rename Attribute",
    color: Cyan500,
    icon: IconProp.Edit,
    tooltip: "Rename an attribute key.",
  },
  [MetricPipelineRuleType.AddAttribute]: {
    label: "Add Attribute",
    color: Green500,
    icon: IconProp.Add,
    tooltip: "Add a new attribute to the data point.",
  },
  [MetricPipelineRuleType.RemoveAttribute]: {
    label: "Remove Attribute",
    color: Orange500,
    icon: IconProp.Close,
    tooltip: "Remove an attribute from the data point.",
  },
  [MetricPipelineRuleType.RedactAttribute]: {
    label: "Redact Attribute",
    color: Purple500,
    icon: IconProp.EyeSlash,
    tooltip: "Replace an attribute's value with a redacted placeholder.",
  },
  [MetricPipelineRuleType.Sample]: {
    label: "Sample",
    color: Teal500,
    icon: IconProp.Percent,
    tooltip: "Probabilistically keep a percentage of matched rows.",
  },
};

const documentationMarkdown: string = `
A pipeline rule changes metric data points as they arrive, before they are stored: drop or sample the ones you do not need, rename a metric or an attribute, or add, remove or redact an attribute.

## How It Works

- Rules run on each data point once it is read and before it is stored.
- A rule scoped to a service runs first, and a **Drop** there ends it. Rules for the whole project run after, on whatever is left.
- A new rule applies to every service. To scope it to one, open **More fields** on the **Match** step and pick it under **Only for one service**.

## What a Rule Does

| Rule type | What it does to the data points it matches |
|-----------|---------------------------------------------|
| **Filter** | Keeps only them, and drops the rest |
| **Drop** | Drops them |
| **Rename Metric** | Renames the metric entered under **Rename From**, and no other |
| **Rename Attribute** | Renames an attribute key wherever it appears on them |
| **Add Attribute** | Adds an attribute with a value you set |
| **Remove Attribute** | Removes an attribute |
| **Redact Attribute** | Replaces an attribute's value with a placeholder |
| **Sample** | Keeps the share of them you set, and drops the rest |

${NAMED_ATTRIBUTE_GUIDE}

## Match Criteria

A new rule acts on **All data points**. Pick **Only data points that match filters** to choose them, with one or more filters:

- **Metric Name**: the metric's name, such as Equal To, Contains, Starts With or Matches Regex.
- **Attribute**: one attribute key. Is Present, Is Not Present, Is Empty and Is Not Empty check the key; Equal To, Contains, Matches Regex and the rest compare its value.
- **Matches Pattern Type**: whether the value holds an email address, a credit card number, a Social Security number, a phone number or an IP address, found as a log or trace scrub rule of that **Pattern Type** finds it. A rule **Scrub It** makes for an IP address, an email address, a card number, a phone number or a Social Security number in an attribute uses it.

With two or more filters, **Match Condition** says how they combine: **All**, where a data point must match every filter, or **Any**, where one is enough.
`;

/*
 * CREATE A METRIC PIPELINE RULE: WHICH DATA POINTS, THEN WHAT HAPPENS TO
 * THEM.
 *
 * It used to open on a "Basic Info" step - a name, a description, a service
 * and an Enabled switch - and asked what the rule matches and does only on
 * the two steps after it. Two steps now, both about the rule, as a log or
 * trace drop filter walks them (Components/Telemetry/DropFilterForm):
 *
 *   - Match: the rule's name and its filters. Match Condition (All / Any)
 *     shows once there are two filters to combine (isFilterConditionNeeded,
 *     the rule the conditions builder follows); until then it keeps its
 *     default, All, which is what the rule is saved with. Then, folded under
 *     More fields: the description, the one service the rule is limited to
 *     (none: every service) and Enabled, on - the header says so in a
 *     sentence while they are left alone.
 *   - Action: what the rule does, and the one or two values that action
 *     needs. The rule is created from here, the last step.
 */

// What the folded section says while everything in it is left alone.
export const PIPELINE_RULE_DEFAULTS_SUMMARY: string = translationKey(
  "The rule applies to every service, and takes effect within a minute of being saved.",
);

/**
 * The sentence under the folded More fields header while its fields hold
 * their defaults - no description, every service, on - or nothing once one
 * is set: the header's chips then say what.
 */
export const getPipelineRuleAdvancedSummary: (
  values: FormValues<MetricPipelineRule>,
) => Array<string> | undefined = (
  values: FormValues<MetricPipelineRule>,
): Array<string> | undefined => {
  const formValues: Record<string, unknown> = (values || {}) as Record<
    string,
    unknown
  >;
  const description: unknown = formValues["description"];
  const service: unknown = normalizeFormValue(formValues["service"]);
  const isEnabled: unknown = normalizeFormValue(formValues["isEnabled"]);

  const hasDescription: boolean =
    typeof description === "string" && description.trim().length > 0;
  const hasService: boolean =
    service !== undefined && service !== null && service !== "";
  const isSwitchedOff: boolean = isEnabled === false;

  return hasDescription || hasService || isSwitchedOff
    ? undefined
    : [PIPELINE_RULE_DEFAULTS_SUMMARY];
};

/*
 * What a rule's type needs is asked for, and the server refuses a rule
 * without it: ingest would leave every data point as it is.
 */
type TypedRule = Pick<FormValues<MetricPipelineRule>, "ruleType">;

const isRenameRule: (rule: TypedRule) => boolean = (
  rule: TypedRule,
): boolean => {
  return (
    rule.ruleType === MetricPipelineRuleType.RenameMetric ||
    rule.ruleType === MetricPipelineRuleType.RenameAttribute
  );
};

const isAttributeRule: (rule: TypedRule) => boolean = (
  rule: TypedRule,
): boolean => {
  return (
    rule.ruleType === MetricPipelineRuleType.AddAttribute ||
    rule.ruleType === MetricPipelineRuleType.RemoveAttribute ||
    rule.ruleType === MetricPipelineRuleType.RedactAttribute
  );
};

const isSampleRule: (rule: TypedRule) => boolean = (
  rule: TypedRule,
): boolean => {
  return rule.ruleType === MetricPipelineRuleType.Sample;
};

// A metric is named by a filter on its name as well as by Rename From.
const isRenameFromRequired: (
  values: FormValues<MetricPipelineRule>,
) => boolean = (values: FormValues<MetricPipelineRule>): boolean => {
  return (
    values.ruleType === MetricPipelineRuleType.RenameAttribute ||
    (values.ruleType === MetricPipelineRuleType.RenameMetric &&
      !MetricPipelineRuleFilterConditionUtil.hasMetricNameFilter(
        values.filters as Array<MetricPipelineRuleFilterCondition> | undefined,
      ))
  );
};

/*
 * What the list says of a rule that does nothing, because it was saved
 * before it was asked for what its type needs.
 */
const getWhyRuleDoesNothing: (
  rule: MetricPipelineRule,
) => string | undefined = (rule: MetricPipelineRule): string | undefined => {
  const isMissing: (text: string | undefined) => boolean = (
    text: string | undefined,
  ): boolean => {
    return !text?.trim();
  };

  if (rule.ruleType === MetricPipelineRuleType.RenameMetric) {
    return isMissing(rule.renameFromKey) && !rule.filters?.length
      ? translationKey(
          "Renames nothing until you enter the metric's current name.",
        )
      : undefined;
  }
  if (isSampleRule(rule)) {
    return typeof rule.samplePercentage === "number"
      ? undefined
      : translationKey("Keeps every data point until you enter a percentage.");
  }

  const isKeyMissing: boolean =
    (isRenameRule(rule) &&
      (isMissing(rule.renameFromKey) || isMissing(rule.renameToKey))) ||
    (isAttributeRule(rule) && isMissing(rule.addAttributeKey));
  return isKeyMissing
    ? translationKey("Changes nothing until you enter the attribute's key.")
    : undefined;
};

const pipelineRuleMoreFields: FormFieldCollapsibleSection<MetricPipelineRule> =
  getAdvancedFormSection<MetricPipelineRule>({
    getSummary: getPipelineRuleAdvancedSummary,
  });

const MetricPipelineRules: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  return (
    <ModelTable<MetricPipelineRule>
      modelType={MetricPipelineRule}
      // Enable or Disable in each row's ⋯ menu: the one that changes the row.
      rowSwitch={{ column: "isEnabled" }}
      query={{
        projectId: ProjectUtil.getCurrentProjectId()!,
      }}
      id="metric-pipeline-rules-table"
      name="Metrics > Settings > Pipeline Rules"
      userPreferencesKey="metric-pipeline-rules-table"
      isDeleteable={true}
      isEditable={true}
      isCreateable={true}
      sortBy="sortOrder"
      sortOrder={SortOrder.Ascending}
      enableDragAndDrop={true}
      dragDropIndexField="sortOrder"
      createEditModalWidth={ModalWidth.Large}
      // No filters yet: the rule matches every data point until some are added.
      createInitialValues={{ filters: [] }}
      cardProps={{
        title: "Metric Pipeline Rules",
        description:
          "Filter, drop, rename, enrich, redact, or sample OpenTelemetry metrics at ingest time. Drag to reorder.",
      }}
      helpContent={{
        title: "How Metric Pipeline Rules Work",
        description: "Drop, rename or redact metric data before it is stored.",
        markdown: documentationMarkdown,
      }}
      noItemsMessage={"No metric pipeline rules yet."}
      formSteps={[
        { title: "Match", id: "match" },
        { title: "Action", id: "action" },
      ]}
      formFields={[
        {
          field: { name: true },
          title: "Name",
          stepId: "match",
          fieldType: FormFieldSchemaType.Text,
          required: true,
          placeholder: "e.g. Drop noisy http.server.duration",
          validation: { minLength: 2 },
        },
        {
          field: { filters: true },
          /*
           * "All data points" or "Only data points that match filters": the
           * editor draws that choice under its own "Applies to" label, as
           * every rule's conditions are asked (RuleAppliesToChoice). Always
           * answered, so never "(Optional)".
           */
          title: "Applies to",
          customElementDrawsOwnLabel: true,
          hideOptionalLabel: true,
          stepId: "match",
          fieldType: FormFieldSchemaType.CustomComponent,
          required: false,
          customValidation: (values: FormValues<MetricPipelineRule>) => {
            return MetricPipelineRuleFilterConditionUtil.getValidationError(
              values.filters as Array<MetricPipelineRuleFilterCondition>,
            );
          },
          getCustomElement: (
            values: FormValues<MetricPipelineRule>,
            elementProps: CustomElementProps,
          ): ReactElement => {
            return (
              <MetricPipelineRuleFilters
                value={
                  values.filters as
                    | Array<MetricPipelineRuleFilterCondition>
                    | undefined
                }
                onChange={(next: Array<MetricPipelineRuleFilterCondition>) => {
                  elementProps.onChange?.(next);
                }}
              />
            );
          },
        },
        /*
         * Only once there are two filters to combine: with one or none, All
         * and Any match the same data points. Hidden, it keeps its default
         * (All), which the rule is saved with.
         */
        {
          field: { filterCondition: true },
          // As every All / Any choice is titled (FilterConditionUtil).
          title: "Match Condition",
          stepId: "match",
          /*
           * Each answer says what it matches, so no sentence above them
           * explains both (the column's, "'All' requires every filter to
           * match (AND). 'Any' ...", was shown here).
           */
          hideColumnDescription: true,
          fieldType: FormFieldSchemaType.RadioButton,
          required: true,
          defaultValue: FilterCondition.All,
          radioButtonOptions: [
            {
              title: "All",
              value: FilterCondition.All,
              description: "Every filter must match.",
            },
            {
              title: "Any",
              value: FilterCondition.Any,
              description: "At least one filter must match.",
            },
          ],
          showIf: (values: FormValues<MetricPipelineRule>): boolean => {
            return isFilterConditionNeeded(values.filters);
          },
        },
        {
          field: { description: true },
          title: "Description",
          stepId: "match",
          fieldType: FormFieldSchemaType.LongText,
          required: false,
          placeholder: "What this rule does and why it's needed.",
          collapsibleSection: pipelineRuleMoreFields,
        },
        {
          field: { service: true },
          title: "Only for one service",
          stepId: "match",
          description:
            "Leave empty for a rule that applies to every service. Rules for one service run before the project-wide ones.",
          fieldType: FormFieldSchemaType.Dropdown,
          required: false,
          dropdownModal: {
            type: Service,
            labelField: "name",
            valueField: "_id",
          },
          collapsibleSection: pipelineRuleMoreFields,
        },
        {
          field: { isEnabled: true },
          title: "Enabled",
          description: "Whether this rule is active.",
          stepId: "match",
          fieldType: FormFieldSchemaType.Toggle,
          required: false,
          defaultValue: true,
          collapsibleSection: pipelineRuleMoreFields,
        },
        {
          field: { ruleType: true },
          title: "Rule Type",
          description:
            "Pick the action this rule will perform when a metric data point matches the criteria above.",
          stepId: "action",
          fieldType: FormFieldSchemaType.CardSelect,
          required: true,
          cardSelectOptions: ruleTypeCardOptions,
          cardSelectSingleColumn: true,
        },
        {
          field: { renameFromKey: true },
          title: "Rename From",
          stepId: "action",
          /*
           * Its own line: the column's, written for the API, named the rule
           * types by their enum names ("For RenameMetric: the existing
           * metric name. For RenameAttribute: ...").
           */
          description: "The current name, exactly as it arrives.",
          fieldType: FormFieldSchemaType.Text,
          required: isRenameFromRequired,
          showIf: isRenameRule,
        },
        {
          field: { renameToKey: true },
          title: "Rename To",
          stepId: "action",
          description: "The name to store it under.",
          fieldType: FormFieldSchemaType.Text,
          required: isRenameRule,
          showIf: isRenameRule,
        },
        {
          field: { addAttributeKey: true },
          title: "Attribute Key",
          stepId: "action",
          description:
            "The attribute to act on, such as deployment.environment.",
          fieldType: FormFieldSchemaType.Text,
          required: isAttributeRule,
          showIf: isAttributeRule,
        },
        {
          field: { addAttributeValue: true },
          title: "Attribute Value",
          stepId: "action",
          description: "The value to give it.",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          showIf: (values: FormValues<MetricPipelineRule>): boolean => {
            return values.ruleType === MetricPipelineRuleType.AddAttribute;
          },
        },
        {
          field: { redactReplacement: true },
          title: "Redact Replacement",
          stepId: "action",
          description:
            "What to write in place of the value. Empty writes [REDACTED].",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "[REDACTED]",
          showIf: (values: FormValues<MetricPipelineRule>): boolean => {
            return values.ruleType === MetricPipelineRuleType.RedactAttribute;
          },
        },
        {
          field: { samplePercentage: true },
          title: "Sample Percentage (% to keep)",
          stepId: "action",
          description: "0 drops everything, 100 keeps everything.",
          fieldType: FormFieldSchemaType.Number,
          required: isSampleRule,
          placeholder: "10",
          showIf: isSampleRule,
        },
      ]}
      showRefreshButton={true}
      searchableFields={["name", "description"]}
      showViewIdButton={true}
      filters={[
        {
          field: { name: true },
          type: FieldType.Text,
          title: "Name",
        },
        {
          field: { ruleType: true },
          type: FieldType.Text,
          title: "Rule Type",
        },
        {
          field: { isEnabled: true },
          type: FieldType.Boolean,
          title: "Enabled",
        },
      ]}
      columns={[
        {
          field: { name: true, description: true },
          title: "Name",
          type: FieldType.Element,
          getElement: (item: MetricPipelineRule): ReactElement => {
            return (
              <div>
                <div className="font-medium text-gray-900">
                  {item.name || translator.translateText("Untitled")}
                </div>
                {item.description && (
                  <div className="text-xs text-gray-500 mt-0.5">
                    {item.description}
                  </div>
                )}
              </div>
            );
          },
        },
        {
          field: {
            ruleType: true,
            renameFromKey: true,
            renameToKey: true,
            addAttributeKey: true,
            samplePercentage: true,
            filters: true,
          },
          title: "Rule Type",
          type: FieldType.Element,
          wrapContent: true,
          getElement: (item: MetricPipelineRule): ReactElement => {
            const key: string = (item.ruleType as string) || "unknown";
            const config: PillConfig = ruleTypeConfig[key] || {
              label: key,
              color: Gray500,
              icon: IconProp.Filter,
              tooltip: key,
            };
            const whyItDoesNothing: string | undefined =
              getWhyRuleDoesNothing(item);
            return (
              <div>
                <Pill
                  text={config.label}
                  color={config.color}
                  tooltip={config.tooltip}
                  isMinimal={true}
                />
                {whyItDoesNothing && (
                  <div className="text-xs text-amber-700 mt-0.5">
                    {translator.translateText(whyItDoesNothing)}
                  </div>
                )}
              </div>
            );
          },
        },
        {
          field: { service: { name: true } },
          title: "Scope",
          type: FieldType.Element,
          getElement: (item: MetricPipelineRule): ReactElement => {
            if (item.service?.name) {
              return (
                <span className="inline-flex items-center text-sm font-medium text-gray-900">
                  <span className="text-gray-500 mr-1">
                    {translator.translateText("Service:")}
                  </span>
                  {item.service.name}
                </span>
              );
            }
            return (
              <span className="text-sm text-gray-500">
                {translator.translateText("Project-wide")}
              </span>
            );
          },
        },
        {
          field: { isEnabled: true },
          title: "Enabled",
          type: FieldType.Boolean,
        },
      ]}
    />
  );
};

export default MetricPipelineRules;
