import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { getGeneratedKeyFormField } from "Common/UI/Components/Forms/Fields/GeneratedKeyField";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import FieldType from "Common/UI/Components/Types/FieldType";
import MetricRecordingRule from "Common/Models/DatabaseModels/MetricRecordingRule";
import RecordingRuleDefinition, {
  RecordingRuleDefinitionUtil,
} from "Common/Types/Metrics/RecordingRuleDefinition";
import {
  getOutputMetricNameFromRuleName,
  isOutputMetricNameTakenRefusal,
} from "Common/Types/Metrics/RecordingRuleOutputMetricName";
import {
  getRecordingRuleAdvancedSummary,
  OUTPUT_METRIC_NAME_IS_ONE_RULES_HELP,
} from "../../../Components/Metrics/RecordingRule/RecordingRuleForm";
import useSharedOutputMetricNames, {
  SharedOutputMetricNames,
} from "../../../Components/Metrics/RecordingRule/UseSharedOutputMetricNames";
import MetricRecordingRuleDefinitionEditor from "../../../Components/Metrics/RecordingRule/MetricRecordingRuleDefinitionEditor";
import { METRIC_RECORDING_RULES } from "../../../Components/Metrics/RecordingRule/RecordingRulesRoute";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { FunctionComponent, ReactElement } from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  LOG_RECORDING_RULE_EVALUATION_LAG_IN_SECONDS,
  LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES,
} from "Common/Utils/Telemetry/LogRecordingRuleWindow";
import { NO_BREAK_SPACE } from "Common/Types/NoBreakSpaces";

const documentationMarkdown: string = `
A recording rule makes a new metric out of the metrics you already have, one point a minute, such as an error rate from a count of errors and a count of requests. Chart it, put it on a dashboard, or alert on it, like any other metric.

## Set Up a Rule

- **Sources**: up to 4 metrics, each with a letter (A, B, C, D), a metric name and an aggregation: Sum, Avg, Count, Min or Max. Each can be narrowed to one attribute's value.
- **Expression**: arithmetic over the letters, with \`+ - * /\`, parentheses and numbers, such as \`A / B * 100\`.
- **Group By**: an attribute key, such as \`service.name\`, for one point per value of it.

The metric's name is made from the rule's name ("HTTP 5xx error rate" writes \`http_5xx_error_rate\`), unless you select **Edit** beside it and type your own.

${OUTPUT_METRIC_NAME_IS_ONE_RULES_HELP}

## When Points Are Written

Each 1-minute bucket is worked out ${LOG_RECORDING_RULE_EVALUATION_LAG_IN_SECONDS}${NO_BREAK_SPACE}seconds after it ends, so late points still land in it. A rule remembers the last minute it wrote: after a restart or other downtime it catches up on the minutes it missed, up to ${LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES}${NO_BREAK_SPACE}minutes back, and never writes a minute twice. A result that is not a number, such as a division by zero, a missing source or an overflow, writes nothing, so dashboards and alerts see a gap rather than a wrong value.

With no group by, a source's Sum or Count of a minute with no points is 0. Any other aggregation of such a minute has no value, nor has a grouped rule's, so a rule that reads it writes nothing for that minute rather than a made-up 0.

## How Points Are Labelled

Every point carries \`oneuptime.derived.rule_id\` with the rule's ID, so you can tell a rule's series from raw data, and its group-by value when it has one.
`;

/*
 * One page: the rule's name - the output metric line under it is made from
 * the name, not asked for - and its definition, with the description and
 * Enabled (on) folded under More fields (Components/Metrics/
 * RecordingRule/RecordingRuleForm says why).
 */
const metricRecordingRuleMoreFields: FormFieldCollapsibleSection<MetricRecordingRule> =
  getAdvancedFormSection<MetricRecordingRule>({
    getSummary: getRecordingRuleAdvancedSummary,
  });

const MetricRecordingRules: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const sharedNames: SharedOutputMetricNames = useSharedOutputMetricNames(
    METRIC_RECORDING_RULES,
  );
  return (
    <ModelTable<MetricRecordingRule>
      modelType={MetricRecordingRule}
      // Enable or Disable in each row's ⋯ menu: the one that changes the row.
      rowSwitch={{ column: "isEnabled" }}
      query={{
        projectId: ProjectUtil.getCurrentProjectId()!,
      }}
      id={METRIC_RECORDING_RULES.tableId}
      name="Metrics > Settings > Recording Rules"
      // Also the key of its filter in the address, which a rule's link sets (RecordingRulesRoute).
      userPreferencesKey={METRIC_RECORDING_RULES.tableId}
      isDeleteable={true}
      isEditable={true}
      isCreateable={true}
      /*
       * By name: every enabled rule is evaluated each minute, on its own,
       * so the list has no order to keep (sortOrder is never read).
       */
      sortBy="name"
      sortOrder={SortOrder.Ascending}
      createEditModalWidth={ModalWidth.Large}
      createInitialValues={{
        isEnabled: true,
        definition: RecordingRuleDefinitionUtil.getEmptyDefinition(),
      }}
      cardProps={{
        title: "Recording Rules",
        description:
          "Compute derived metrics from expressions over your existing metrics. Results are materialized as new series, so dashboards and alerts can query cheap pre-computed values.",
      }}
      // Rules that shared an output metric name before one was refused (#18721).
      topContent={sharedNames.notice}
      onFetchSuccess={sharedNames.readRules}
      helpContent={{
        title: "How Recording Rules Work",
        description:
          "Define a new metric as an expression over other metrics, evaluated every minute.",
        markdown: documentationMarkdown,
      }}
      noItemsMessage={"No recording rules yet."}
      formFields={[
        {
          field: { name: true },
          title: "Name",
          fieldType: FormFieldSchemaType.Text,
          required: true,
          placeholder: "e.g. HTTP 5xx error rate",
          validation: { minLength: 2 },
        },
        /*
         * On Create, made from the rule's name as it is typed (and by the
         * server when the create leaves it out); never asked for. Right
         * under the name it is made from.
         */
        getGeneratedKeyFormField<MetricRecordingRule>({
          field: { outputMetricName: true },
          nameField: "name",
          title: "Output Metric Name",
          makeKey: getOutputMetricNameFromRuleName,
          placeholder: "e.g. http.error_rate",
          description:
            "The name the new derived metric will be written under. Must be unique per project.",
          ownsServerError: isOutputMetricNameTakenRefusal,
        }),
        // On Edit, a rule's output metric can still be renamed.
        {
          field: { outputMetricName: true },
          title: "Output Metric Name",
          description:
            "The name the new derived metric will be written under. Must be unique per project.",
          fieldType: FormFieldSchemaType.Text,
          required: true,
          placeholder: "e.g. http.error_rate",
          doNotShowWhenCreating: true,
          ownsServerError: isOutputMetricNameTakenRefusal,
        },
        {
          field: { definition: true },
          title: "Definition",
          description:
            "Pick your source metrics, write the expression that combines them, and optionally split the result by an attribute.",
          fieldType: FormFieldSchemaType.CustomComponent,
          required: true,
          customValidation: (values: FormValues<MetricRecordingRule>) => {
            return RecordingRuleDefinitionUtil.getValidationError(
              values.definition as RecordingRuleDefinition | undefined,
            );
          },
          getCustomElement: (
            values: FormValues<MetricRecordingRule>,
            elementProps: CustomElementProps,
          ): ReactElement => {
            return (
              <MetricRecordingRuleDefinitionEditor
                value={values.definition as RecordingRuleDefinition | undefined}
                onChange={(next: RecordingRuleDefinition) => {
                  elementProps.onChange?.(next);
                }}
              />
            );
          },
        },
        {
          field: { description: true },
          title: "Description",
          description: "What this rule computes and why.",
          fieldType: FormFieldSchemaType.LongText,
          required: false,
          placeholder: "What this rule computes and why.",
          collapsibleSection: metricRecordingRuleMoreFields,
        },
        {
          field: { isEnabled: true },
          title: "Enabled",
          description:
            "Only enabled rules are evaluated each minute. You can pause a rule any time.",
          fieldType: FormFieldSchemaType.Toggle,
          required: false,
          collapsibleSection: metricRecordingRuleMoreFields,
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
          field: { outputMetricName: true },
          type: FieldType.Text,
          title: "Output Metric",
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
          getElement: (item: MetricRecordingRule): ReactElement => {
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
          field: { outputMetricName: true },
          title: "Output Metric",
          type: FieldType.Element,
          getElement: (item: MetricRecordingRule): ReactElement => {
            return (
              <code className="text-sm font-mono text-indigo-600">
                {item.outputMetricName || ""}
              </code>
            );
          },
        },
        {
          field: { definition: true },
          title: "Expression",
          type: FieldType.Element,
          getElement: (item: MetricRecordingRule): ReactElement => {
            const raw: unknown = item.definition as unknown;
            let expr: string = "";
            if (typeof raw === "string") {
              try {
                const parsed: { expression?: string } = JSON.parse(raw);
                expr = parsed.expression ?? "";
              } catch {
                expr = "";
              }
            } else if (raw && typeof raw === "object") {
              expr = (raw as { expression?: string }).expression ?? "";
            }
            return (
              <code className="text-sm font-mono text-gray-700">{expr}</code>
            );
          },
        },
        {
          field: { computedUntil: true },
          title: "Computed Until",
          type: FieldType.DateTime,
          noValueMessage: "Not run yet",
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

export default MetricRecordingRules;
