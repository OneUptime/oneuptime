import {
  DATA_SECURITY_AI_AUTONOMY_LABELS,
  DATA_SECURITY_AI_WORK_LABELS,
  DataSecurityAiRulesCopy,
} from "./DataSecurityAiCopy";
import { getRuleAiContextFormField } from "../AI/RuleAiContextField";
import {
  RuleLlmProviderChoices,
  withRuleLlmProviderSummary,
} from "../AI/RuleLlmProviderCopy";
import {
  getRuleLlmProviderFormField,
  useRuleLlmProviderChoices,
} from "../AI/RuleLlmProviderField";
import { RULE_ENABLED_DESCRIPTION } from "../../Utils/Form/ResourceRuleForm";
import {
  STORE_ENVIRONMENT_OPTIONS,
  STORE_KIND_OPTIONS,
  STORE_PROVIDER_OPTIONS,
  STORE_SENSITIVITY_OPTIONS,
} from "./StoreFieldOptions";
import AutoRemediationRule from "Common/Models/DatabaseModels/AutoRemediationRule";
import Label from "Common/Models/DatabaseModels/Label";
import Service from "Common/Models/DatabaseModels/Service";
import AutoRemediationTriggerEntity from "Common/Types/AutoRemediation/AutoRemediationTriggerEntity";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import DataCategory, {
  ALL_DATA_CATEGORIES,
} from "Common/Types/DataSecurity/DataCategory";
import {
  DATA_SECURITY_AI_WORK_AUTONOMIES,
  DATA_SECURITY_AI_WORKS,
  DataSecurityAiAutonomy,
  DataSecurityAiWork,
  getDataSecurityAiRuleAutonomy,
} from "Common/Types/DataSecurity/DataSecurityAi";
import {
  ALL_DATA_SECURITY_CHECK_GROUPS,
  DATA_SECURITY_CHECKS,
  DataSecurityCheckGroup,
  DataSecurityCheckInfo,
} from "Common/Types/DataSecurity/DataSecurityCheckCatalog";
import RuleCriteriaSubject from "Common/Types/Rules/RuleCriteriaSubject";
import SecuritySeverity from "Common/Types/SecuritySeverity";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import EnabledPill from "Common/UI/Components/Pill/EnabledPill";
import FieldType from "Common/UI/Components/Types/FieldType";
import { LABEL_WITH_COLON } from "Common/UI/Utils/LabelWithColon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useMemo,
  useRef,
} from "react";

/*
 * DATA SECURITY'S AI RULES (#10364): which Data Security issues OneUptime AI
 * works on, and for each kind of work - analyze, contain, fix, judge -
 * whether it is off, suggested for a person's approval, or done without
 * asking. One AutoRemediationRule each, with the DataSecurityIssue trigger,
 * as Incidents' and Alerts' AI rules are theirs: one place answers what AI
 * may do without asking in the project.
 *
 * A rule matches an issue by its check or check group, its severity, and
 * its store's sensitivity, kind, provider, environment, labels, data
 * categories and service. Its form asks it as every AI rule's form does:
 * which issues (one conditions builder, on "All issues" or "Only issues
 * that match conditions"), then what OneUptime AI may do with them - with
 * the LLM provider it uses and the notes it reads under More fields - then
 * the rule's name. With no
 * rule, the project's defaults apply (getDefaultDataSecurityAiWork). What
 * runs without asking is still held to the change's own safety: deleting
 * data and paging people always ask, whatever a rule says.
 *
 * The server holds each rule to these words (AutoRemediationRuleService):
 * Analyze is Off or Automatically, and a rule that does nothing is
 * refused, with why.
 */

export const DATA_SECURITY_AI_RULES_TABLE_ID: string = "data-security-ai-rules";

/*
 * The AI rules this table lists and makes: Data Security issues' own. The
 * one AI rule model is split between tables by its trigger, each reading
 * only its own, so a rule is edited in one place (AiRulesTable for
 * incidents and alerts, TelemetryAiRulesTable for telemetry products).
 */
const triggerEntityType: AutoRemediationTriggerEntity =
  AutoRemediationTriggerEntity.DataSecurityIssue;

const SEVERITY_OPTIONS: Array<DropdownOption> = [
  { label: "Critical", value: SecuritySeverity.Critical },
  { label: "High", value: SecuritySeverity.High },
  { label: "Medium", value: SecuritySeverity.Medium },
  { label: "Low", value: SecuritySeverity.Low },
];

const CHECK_OPTIONS: Array<DropdownOption> = DATA_SECURITY_CHECKS.map(
  (check: DataSecurityCheckInfo): DropdownOption => {
    return { label: check.title, value: check.id };
  },
);

const CHECK_GROUP_OPTIONS: Array<DropdownOption> =
  ALL_DATA_SECURITY_CHECK_GROUPS.map(
    (group: DataSecurityCheckGroup): DropdownOption => {
      return { label: group, value: group };
    },
  );

const DATA_CATEGORY_OPTIONS: Array<DropdownOption> = ALL_DATA_CATEGORIES.map(
  (category: DataCategory): DropdownOption => {
    return { label: category, value: category };
  },
);

// A kind of work's choices: Analyze is never Suggest, it changes nothing.
function autonomyOptions(work: DataSecurityAiWork): Array<DropdownOption> {
  return DATA_SECURITY_AI_WORK_AUTONOMIES[work].map(
    (autonomy: DataSecurityAiAutonomy): DropdownOption => {
      return {
        label: DATA_SECURITY_AI_AUTONOMY_LABELS[autonomy],
        value: autonomy,
      };
    },
  );
}

const WORK_DESCRIPTIONS: Readonly<Record<DataSecurityAiWork, string>> = {
  [DataSecurityAiWork.Analyze]: DataSecurityAiRulesCopy.analyzeDescription,
  [DataSecurityAiWork.Contain]: DataSecurityAiRulesCopy.containDescription,
  [DataSecurityAiWork.Fix]: DataSecurityAiRulesCopy.fixDescription,
  [DataSecurityAiWork.Judge]: DataSecurityAiRulesCopy.judgeDescription,
};

// A new rule starts from the project's defaults: analyze, and suggest the rest.
const NEW_RULE_VALUES: FormValues<AutoRemediationRule> = {
  dataSecurityAnalyze: DataSecurityAiAutonomy.WithoutAsking,
  dataSecurityContain: DataSecurityAiAutonomy.Suggest,
  dataSecurityFix: DataSecurityAiAutonomy.Suggest,
  dataSecurityJudge: DataSecurityAiAutonomy.Suggest,
} as FormValues<AutoRemediationRule>;

/*
 * AI rules are the project's, read and written with the AI rule permissions
 * (Project Owner and Admin, or Read, Create and Edit AI Rule): the Security
 * roles read what OneUptime AI proposed and did, not what the project lets
 * it do. Refused, the card is not drawn - the page's lists still are. While
 * the permission snapshot is still on its way nobody is refused, and the
 * list asks the server as it always does.
 */
function isRefusedReadingRules(): boolean {
  const gate: PermissionGateResult = PermissionGate.check(
    new AutoRemediationRule(),
    ModelAction.Read,
  );

  return !gate.isAllowed && Boolean(gate.disabledReason);
}

const RulesTable: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The project's LLM providers, for the folded line to name a rule's
   * provider - or the default one - by. Read through a ref: a form may hold
   * on to the fields it was opened with.
   */
  const llmProviderChoices: RuleLlmProviderChoices | null =
    useRuleLlmProviderChoices();
  const llmProviderChoicesRef: MutableRefObject<RuleLlmProviderChoices | null> =
    useRef<RuleLlmProviderChoices | null>(llmProviderChoices);
  llmProviderChoicesRef.current = llmProviderChoices;

  const moreWorkFields: FormFieldCollapsibleSection<AutoRemediationRule> =
    useMemo(() => {
      return getAdvancedFormSection<AutoRemediationRule>({
        getSummary: (
          values: FormValues<AutoRemediationRule>,
        ): Array<string> | undefined => {
          return withRuleLlmProviderSummary(
            undefined,
            values,
            llmProviderChoicesRef.current,
          );
        },
      });
    }, []);

  return (
    <ModelTable<AutoRemediationRule>
      modelType={AutoRemediationRule}
      // Enable or Disable in each row's ⋯ menu, as the other AI rules have it.
      rowSwitch={{ column: "isEnabled" }}
      id={DATA_SECURITY_AI_RULES_TABLE_ID}
      userPreferencesKey={DATA_SECURITY_AI_RULES_TABLE_ID}
      name="Data Security AI Rules"
      query={{ triggerEntityType: triggerEntityType }}
      isDeleteable={true}
      isEditable={true}
      isCreateable={true}
      isViewable={false}
      showRefreshButton={true}
      createEditModalWidth={ModalWidth.Large}
      sortBy="name"
      sortOrder={SortOrder.Ascending}
      cardProps={{
        title: DataSecurityAiRulesCopy.title,
        description: DataSecurityAiRulesCopy.description,
      }}
      noItemsMessage={DataSecurityAiRulesCopy.empty}
      createInitialValues={NEW_RULE_VALUES}
      onBeforeCreate={(
        rule: AutoRemediationRule,
      ): Promise<AutoRemediationRule> => {
        rule.triggerEntityType = triggerEntityType;
        return Promise.resolve(rule);
      }}
      selectMoreFields={{
        isEnabled: true,
        dataSecurityAnalyze: true,
        dataSecurityContain: true,
        dataSecurityFix: true,
        dataSecurityJudge: true,
      }}
      filters={[
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { isEnabled: true },
          title: "Enabled",
          type: FieldType.Boolean,
        },
      ]}
      columns={[
        { field: { name: true }, title: "Name", type: FieldType.Text },
        {
          field: { dataSecurityContain: true },
          title: DataSecurityAiRulesCopy.whatItDoes,
          type: FieldType.Element,
          disableSort: true,
          getElement: (rule: AutoRemediationRule): ReactElement => {
            return (
              <ul className="space-y-0.5 text-sm text-gray-700">
                {DATA_SECURITY_AI_WORKS.map(
                  (work: DataSecurityAiWork): ReactElement => {
                    return (
                      <li key={work}>
                        {translator.translateTemplate(LABEL_WITH_COLON, {
                          label:
                            translator.translateText(
                              DATA_SECURITY_AI_WORK_LABELS[work],
                            ) || DATA_SECURITY_AI_WORK_LABELS[work],
                        })}{" "}
                        {translator.translateText(
                          DATA_SECURITY_AI_AUTONOMY_LABELS[
                            getDataSecurityAiRuleAutonomy(rule, work)
                          ],
                        )}
                      </li>
                    );
                  },
                )}
              </ul>
            );
          },
        },
        {
          field: { isEnabled: true },
          title: "Status",
          type: FieldType.Boolean,
          getElement: (rule: AutoRemediationRule): ReactElement => {
            return <EnabledPill isEnabled={rule.isEnabled} />;
          },
        },
      ]}
      // "All issues" or "Only issues that match conditions".
      ruleCriteriaSubject={RuleCriteriaSubject.DataSecurityIssues}
      /*
       * As every AI rule's form: which issues, then what OneUptime AI may
       * do with them, then the rule's name.
       */
      formSteps={[
        { title: DataSecurityAiRulesCopy.matchSection, id: "match-criteria" },
        { title: DataSecurityAiRulesCopy.worksSection, id: "work" },
        { title: "Name", id: "name" },
      ]}
      formFields={[
        // Which issues: drawn as one conditions builder, on "All issues".
        {
          field: { dataSecuritySeverities: true },
          hideColumnDescription: true,
          title: "Severity",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: SEVERITY_OPTIONS,
          required: false,
        },
        {
          field: { dataSecurityChecks: true },
          hideColumnDescription: true,
          title: "Checks",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: CHECK_OPTIONS,
          required: false,
        },
        {
          field: { dataSecurityCheckGroups: true },
          hideColumnDescription: true,
          title: "Check Groups",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: CHECK_GROUP_OPTIONS,
          required: false,
        },
        {
          field: { dataStoreSensitivities: true },
          hideColumnDescription: true,
          title: "Sensitivity",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: STORE_SENSITIVITY_OPTIONS,
          required: false,
        },
        {
          field: { dataStoreKinds: true },
          hideColumnDescription: true,
          title: "Kind",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: STORE_KIND_OPTIONS,
          required: false,
        },
        {
          field: { dataStoreProviders: true },
          hideColumnDescription: true,
          title: "Provider",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: STORE_PROVIDER_OPTIONS,
          required: false,
        },
        {
          field: { dataStoreEnvironments: true },
          hideColumnDescription: true,
          title: "Environment",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: STORE_ENVIRONMENT_OPTIONS,
          required: false,
        },
        {
          field: { dataStoreLabels: true },
          hideColumnDescription: true,
          title: "Store Labels",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Label,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
        },
        {
          field: { dataCategories: true },
          hideColumnDescription: true,
          title: "Data Categories",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownOptions: DATA_CATEGORY_OPTIONS,
          required: false,
        },
        /*
         * For a store that is a service's telemetry: the service - picked,
         * by its labels or by its name, as a telemetry AI rule matches it
         * (DataSecurityAiRuleMatch reads all three).
         */
        {
          field: { services: true },
          title: "Services",
          description: DataSecurityAiRulesCopy.servicesDescription,
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Service,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
        },
        {
          field: { serviceLabels: true },
          title: "Service Labels",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Label,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
          hideColumnDescription: true,
          placeholder: "Select Service Labels",
        },
        {
          field: { serviceNamePattern: true },
          title: "Service Name",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          hideColumnDescription: true,
          placeholder: "checkout|payments",
        },
        // What OneUptime AI may do, kind by kind: Analyze is never Suggest.
        {
          field: { dataSecurityAnalyze: true },
          title: DATA_SECURITY_AI_WORK_LABELS[DataSecurityAiWork.Analyze],
          description: WORK_DESCRIPTIONS[DataSecurityAiWork.Analyze],
          stepId: "work",
          fieldType: FormFieldSchemaType.Dropdown,
          dropdownOptions: autonomyOptions(DataSecurityAiWork.Analyze),
          required: true,
        },
        {
          field: { dataSecurityContain: true },
          title: DATA_SECURITY_AI_WORK_LABELS[DataSecurityAiWork.Contain],
          description: WORK_DESCRIPTIONS[DataSecurityAiWork.Contain],
          stepId: "work",
          fieldType: FormFieldSchemaType.Dropdown,
          dropdownOptions: autonomyOptions(DataSecurityAiWork.Contain),
          required: true,
        },
        {
          field: { dataSecurityFix: true },
          title: DATA_SECURITY_AI_WORK_LABELS[DataSecurityAiWork.Fix],
          description: WORK_DESCRIPTIONS[DataSecurityAiWork.Fix],
          stepId: "work",
          fieldType: FormFieldSchemaType.Dropdown,
          dropdownOptions: autonomyOptions(DataSecurityAiWork.Fix),
          required: true,
        },
        {
          field: { dataSecurityJudge: true },
          title: DATA_SECURITY_AI_WORK_LABELS[DataSecurityAiWork.Judge],
          description: WORK_DESCRIPTIONS[DataSecurityAiWork.Judge],
          stepId: "work",
          fieldType: FormFieldSchemaType.Dropdown,
          dropdownOptions: autonomyOptions(DataSecurityAiWork.Judge),
          required: true,
        },
        // The LLM provider for the rule's work: none is the default.
        getRuleLlmProviderFormField<AutoRemediationRule>({
          stepId: "work",
          collapsibleSection: moreWorkFields,
          dataTestId: "data-security-ai-rule-llm-provider-field",
          getChoices: (): RuleLlmProviderChoices | null => {
            return llmProviderChoicesRef.current;
          },
        }),
        // Notes about the issues it matches, for the work the rule has done.
        getRuleAiContextFormField<AutoRemediationRule>({
          stepId: "work",
          collapsibleSection: moreWorkFields,
          translator,
        }),
        /*
         * Its name, its Enabled switch on the Edit form only (a rule starts
         * on), and its description folded under More fields, as every rule
         * form ends.
         */
        {
          field: { name: true },
          title: "Name",
          stepId: "name",
          fieldType: FormFieldSchemaType.Text,
          required: true,
          placeholder: DataSecurityAiRulesCopy.namePlaceholder,
        },
        {
          field: { isEnabled: true },
          title: "Enabled",
          description: RULE_ENABLED_DESCRIPTION,
          stepId: "name",
          fieldType: FormFieldSchemaType.Toggle,
          doNotShowWhenCreating: true,
          required: false,
        },
        {
          field: { description: true },
          title: "Description",
          stepId: "name",
          fieldType: FormFieldSchemaType.LongText,
          required: false,
          collapsibleSection: getAdvancedFormSection<AutoRemediationRule>(),
        },
      ]}
    />
  );
};

const DataSecurityAiRulesTable: FunctionComponent = (): ReactElement | null => {
  return isRefusedReadingRules() ? null : <RulesTable />;
};

export default DataSecurityAiRulesTable;
