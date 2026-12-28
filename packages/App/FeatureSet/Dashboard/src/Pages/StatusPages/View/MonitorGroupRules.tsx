import EnabledPill from "Common/UI/Components/Pill/EnabledPill";
import RuleSettingsPageProps from "../../RuleSettingsPageProps";
import PageMap from "../../../Utils/PageMap";
import RuleViewPageUtil from "../../../Utils/RuleViewPage";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import UptimePrecision from "Common/Types/StatusPage/UptimePrecision";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import RuleTable from "Common/UI/Components/RuleRun/RuleTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import Label from "Common/Models/DatabaseModels/Label";
import StatusPageMonitorGroupRule from "Common/Models/DatabaseModels/StatusPageMonitorGroupRule";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { RULE_NAME_MAX_LENGTH } from "../../../Utils/Form/ResourceRuleForm";
import StatusPageMonitorGroupRuleCopy, {
  followGroupWithMonitorGroupRuleName,
  getStatusPageMonitorGroupRuleName,
} from "../../../Components/StatusPage/StatusPageMonitorGroupRuleForm";
import fetchStatusPageGroupOptions from "../../../Components/StatusPage/StatusPageGroupDropdownOptions";

const monitorGroupRuleDocumentation: string = `
A monitor group rule adds monitor groups to a group on this status page for you. Describe the monitor groups once, and every monitor group that matches shows up as one row in the group you chose, without picking each one or typing its display name.

## How Rules Add Monitor Groups

- A rule runs as soon as you create or change it, against every monitor group that exists, and again whenever a monitor group is created or its labels or name change.
- A monitor group already on the page is never added a second time.
- **Run Now** on a rule's page syncs this status page with it straight away.

## Match Criteria

Add conditions on a monitor group's labels or name. A pattern is a case-insensitive regular expression (\`^team-.*\`) or a \`*\` wildcard (\`*checkout*\`); one that is neither is refused when you save.

## Rules and Monitor Groups Added by Hand

A rule only removes what it added. A monitor group you added to this page by hand is never adopted by a rule when it matches, and never removed when it stops matching or when a rule is deleted. Disabling or deleting a rule removes the monitor groups it added.
`;

/*
 * More fields, folded at the end of the Group step: how each monitor group
 * a rule adds is shown, at the rule's own defaults, and the rule's
 * description - as on a monitor rule (MonitorRules.tsx).
 */
const advancedSection: FormFieldCollapsibleSection<StatusPageMonitorGroupRule> =
  getAdvancedFormSection<StatusPageMonitorGroupRule>();

/*
 * Status Pages -> a page -> Rules -> Monitor Group Rules (#13167): the
 * Monitor Rules page's twin for monitor groups, linked from the menu only
 * where the project has monitor groups turned on.
 */
const StatusPageMonitorGroupRulesPage: FunctionComponent<
  RuleSettingsPageProps
> = (props: RuleSettingsPageProps): ReactElement => {
  const translator: Translator = useTranslator();
  const viewRuleId: ObjectID | undefined = RuleViewPageUtil.getViewRuleId(
    props,
    StatusPageMonitorGroupRule,
  );

  /*
   * The status page is the route's model id. On a rule's view page the rule
   * id is the last URL segment, so the status page id is the one before it.
   */
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(
    props.ruleViewModelType ? 2 : 1,
  );

  // The page's groups, by their full path (StatusPageGroupDropdownOptions).
  const fetchGroupOptions: () => Promise<
    Array<DropdownOption>
  > = async (): Promise<Array<DropdownOption>> => {
    return await fetchStatusPageGroupOptions(modelId);
  };

  return (
    <Fragment>
      <RuleTable<StatusPageMonitorGroupRule>
        modelType={StatusPageMonitorGroupRule}
        viewRuleId={viewRuleId}
        listRoute={RuleViewPageUtil.getListRoute(
          PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULES,
          modelId,
        )}
        getRuleViewRoute={(rule: StatusPageMonitorGroupRule): Route => {
          return RuleViewPageUtil.getRuleViewRoute(
            PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULE_VIEW,
            rule,
            modelId,
          );
        }}
        id="status-page-monitor-group-rules-table"
        name="Status Page > Monitor Group Rules"
        singularName={StatusPageMonitorGroupRuleCopy.singularName}
        pluralName={StatusPageMonitorGroupRuleCopy.pluralName}
        userPreferencesKey="status-page-monitor-group-rules-table"
        saveFilterProps={{
          tableId: "status-page-monitor-group-rules-table",
        }}
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        createEditModalWidth={ModalWidth.Large}
        query={{
          statusPageId: modelId,
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        onBeforeCreate={(
          item: StatusPageMonitorGroupRule,
        ): Promise<StatusPageMonitorGroupRule> => {
          if (!props.currentProject || !props.currentProject._id) {
            throw new BadDataException(
              "No project is selected. Open a project, then create the rule again.",
            );
          }
          item.statusPageId = modelId;
          item.projectId = new ObjectID(props.currentProject._id);
          return Promise.resolve(item);
        }}
        cardProps={{
          title: "Monitor Group Rules",
          description:
            "Add monitor groups to this status page by matching them, instead of picking each one by hand. Every monitor group that matches a rule is added to the group the rule names, as one row.",
        }}
        helpContent={{
          title: "How Status Page Monitor Group Rules Work",
          description:
            "Match monitor groups by label or name and add them to a group automatically.",
          markdown: monitorGroupRuleDocumentation,
        }}
        sortBy="name"
        sortOrder={SortOrder.Ascending}
        selectMoreFields={{ isEnabled: true }}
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
            field: {
              statusPageGroup: {
                name: true,
              },
            },
            title: "Adds Monitor Groups To",
            type: FieldType.Text,
            getElement: (item: StatusPageMonitorGroupRule): ReactElement => {
              return (
                <span>
                  {item.statusPageGroup?.name ||
                    translator.translateText("Top of page")}
                </span>
              );
            },
          },
          {
            field: { isEnabled: true },
            title: "Status",
            type: FieldType.Element,
            getElement: (item: StatusPageMonitorGroupRule): ReactElement => {
              return <EnabledPill isEnabled={item.isEnabled} />;
            },
          },
        ]}
        formSteps={[
          { title: "Match", id: "match-criteria" },
          { title: "Group", id: "group" },
        ]}
        formFields={[
          {
            field: { monitorGroupLabels: true },
            title: "Monitor Group Labels",
            stepId: "match-criteria",
            sectionTitle: "Match by Attributes",
            sectionDescription:
              "Match monitor groups carrying at least one of these labels. Leave empty to skip the label filter.",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: Label,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Select Monitor Group Labels",
          },
          {
            field: { monitorGroupNamePattern: true },
            title: "Monitor Group Name",
            stepId: "match-criteria",
            sectionTitle: "Match by Pattern",
            sectionDescription:
              "Case-insensitive regex (^team-.*) or a * wildcard (*checkout*), matched against the monitor group name. Use .* to match every monitor group.",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "^team-.* or *team*",
          },
          {
            field: { statusPageGroup: true },
            title: StatusPageMonitorGroupRuleCopy.groupFieldTitle,
            description: StatusPageMonitorGroupRuleCopy.groupFieldDescription,
            stepId: "group",
            fieldType: FormFieldSchemaType.Dropdown,
            fetchDropdownOptions: fetchGroupOptions,
            required: false,
            placeholder: StatusPageMonitorGroupRuleCopy.groupPlaceholder,
            // The name follows the group, until somebody types their own.
            onChange:
              followGroupWithMonitorGroupRuleName<StatusPageMonitorGroupRule>(),
          },
          {
            field: { name: true },
            title: "Name",
            description: StatusPageMonitorGroupRuleCopy.nameDescription,
            stepId: "group",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            // A new rule, with no group picked yet, puts its rows on top.
            defaultValue: getStatusPageMonitorGroupRuleName([]),
            placeholder: StatusPageMonitorGroupRuleCopy.namePlaceholder,
            validation: { minLength: 2, maxLength: RULE_NAME_MAX_LENGTH },
          },
          {
            field: { isEnabled: true },
            title: "Enabled",
            stepId: "group",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: true,
            description: StatusPageMonitorGroupRuleCopy.enabledDescription,
          },
          {
            field: { showCurrentStatus: true },
            title: "Show Current Resource Status",
            stepId: "group",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: true,
            description:
              "Current resource status will be shown beside every monitor group this rule adds.",
            collapsibleSection: advancedSection,
          },
          {
            field: { showUptimePercent: true },
            title: "Show Uptime %",
            stepId: "group",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: true,
            description:
              "Show uptime percentage beside every monitor group this rule adds.",
            collapsibleSection: advancedSection,
          },
          {
            field: { uptimePercentPrecision: true },
            title: "Select Uptime Precision",
            stepId: "group",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(UptimePrecision),
            showIf: (item: FormValues<StatusPageMonitorGroupRule>): boolean => {
              return Boolean(item.showUptimePercent);
            },
            defaultValue: UptimePrecision.ONE_DECIMAL,
            required: false,
            collapsibleSection: advancedSection,
          },
          {
            field: { showStatusHistoryChart: true },
            title: "Show Status History Chart",
            stepId: "group",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            defaultValue: true,
            description:
              "Show the status history chart for every monitor group this rule adds.",
            collapsibleSection: advancedSection,
          },
          {
            field: { description: true },
            title: "Description",
            stepId: "group",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            hideColumnDescription: true,
            collapsibleSection: advancedSection,
          },
        ]}
        showRefreshButton={true}
      />
    </Fragment>
  );
};

export default StatusPageMonitorGroupRulesPage;
