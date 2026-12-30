import EnabledPill from "Common/UI/Components/Pill/EnabledPill";
import { EPISODE_RULES_TAB } from "../../../Components/Rules/EpisodeRulesTabQuery";
import RuleSettingsPageProps from "../../RuleSettingsPageProps";
import PageMap from "../../../Utils/PageMap";
import RuleViewPageUtil from "../../../Utils/RuleViewPage";
import {
  getCreatorTeamOwnerRuleActionFields,
  getOwnerRuleActionFields,
  getOwnerRuleFormSteps,
} from "../../../Utils/Form/ResourceRuleForm";
import getMonitorTypeConditionField from "../../../Utils/Form/MonitorTypeConditionField";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import RuleTable from "Common/UI/Components/RuleRun/RuleTable";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import FieldType from "Common/UI/Components/Types/FieldType";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import AlertOwnerRule from "Common/Models/DatabaseModels/AlertOwnerRule";
import AlertEpisodeOwnerRule from "Common/Models/DatabaseModels/AlertEpisodeOwnerRule";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import Label from "Common/Models/DatabaseModels/Label";

const alertOwnerDocumentation: string = `
An owner rule makes people and teams owners of every new alert it matches, so the right people own an alert from the moment it is created.

## How It Works

- Rules run as each alert is created. To add owners to alerts you already have, open a rule and select **Run Now**.
- Every rule that matches adds its owners. An owner the alert already has is not added twice.
- Whoever creates an alert owns it, whatever the rules say. The summary step of **Create Alert** lists each rule that will run, and whom it will add.

## Match Criteria

Add conditions on the alert, such as its monitor, severity, labels or title, and choose whether all of them or any one must match.

## Owners a Rule Copies

Under **Inherit Owners**, a rule can also add the owners of the alert's monitor, and of the hosts, Kubernetes clusters, Docker hosts, Podman hosts and services it affects.

**Creator's Team** adds each team you list that the person creating the alert is in. An alert created by a monitor, a workflow or an API key has no creator, so it gets none of these teams.

## Telling the New Owners

With **Notify Owners** on (the default), the people and teams a rule adds are told they now own the alert. Turn it off to add them quietly.
`;

const alertEpisodeOwnerDocumentation: string = `
An episode owner rule makes people and teams owners of every new alert episode it matches, so each episode has someone responsible for it.

## How It Works

- Rules run as each episode opens. To add owners to episodes you already have, open a rule and select **Run Now**.
- Every rule that matches adds its owners. An owner the episode already has is not added twice.
- With **Notify Owners** on (the default), the people and teams a rule adds are told.

## Match Criteria

Add conditions on the episode, such as its severity, labels or title, and choose whether all of them or any one must match.
`;

interface RulesTableProps {
  // Set when the page is routed as this rule's view page.
  viewRuleId?: ObjectID | undefined;
}

const AlertRulesTable: FunctionComponent<RulesTableProps> = (
  props: RulesTableProps,
): ReactElement => {
  return (
    <RuleTable<AlertOwnerRule>
      modelType={AlertOwnerRule}
      viewRuleId={props.viewRuleId}
      listRoute={RuleViewPageUtil.getListRoute(
        PageMap.ALERTS_SETTINGS_OWNER_RULES,
      )}
      getRuleViewRoute={(rule: AlertOwnerRule): Route => {
        return RuleViewPageUtil.getRuleViewRoute(
          PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW,
          rule,
        );
      }}
      id="alert-owner-rules-table"
      name="Settings > Alert Owner Rules"
      userPreferencesKey="alert-owner-rules-table"
      saveFilterProps={{
        tableId: "alert-owner-rules-table",
      }}
      isDeleteable={true}
      isEditable={true}
      isCreateable={true}
      showDuplicateButton={true}
      createEditModalWidth={ModalWidth.Large}
      cardProps={{
        title: "Alert Owner Rules",
        description:
          "Auto-assign owner users and teams when matching alerts are created.",
      }}
      helpContent={{
        title: "How Alert Owner Rules Work",
        description: "Match alerts and add owner users/teams automatically.",
        markdown: alertOwnerDocumentation,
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
          field: { description: true },
          title: "Description",
          type: FieldType.Text,
        },
        {
          field: { isEnabled: true },
          title: "Status",
          type: FieldType.Boolean,
          getElement: (item: AlertOwnerRule): ReactElement => {
            return <EnabledPill isEnabled={item.isEnabled} />;
          },
        },
      ]}
      formSteps={getOwnerRuleFormSteps<AlertOwnerRule>()}
      formFields={[
        {
          field: { monitors: true },
          title: "Monitors",
          stepId: "match-criteria",
          sectionTitle: "Match by Attributes",
          sectionDescription:
            "Filter alerts by which monitor produced them and their severity/labels. Leave a filter empty to skip it.",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Monitor,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
          placeholder: "Select Monitors",
        },
        {
          field: { alertSeverities: true },
          title: "Alert Severities",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: AlertSeverity,
            labelField: "name",
            valueField: "_id",
            sort: {
              order: SortOrder.Ascending,
            },
          },
          required: false,
          placeholder: "Select Severities",
        },
        {
          field: { alertLabels: true },
          title: "Alert Labels",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Label,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
          placeholder: "Select Alert Labels",
        },
        {
          field: { monitorLabels: true },
          title: "Monitor Labels",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Label,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
          placeholder: "Select Monitor Labels",
        },
        getMonitorTypeConditionField<AlertOwnerRule>(),
        {
          field: { alertTitlePattern: true },
          title: "Alert Title",
          stepId: "match-criteria",
          sectionTitle: "Match by Pattern",
          sectionDescription:
            "Case-insensitive regex matched against alert and monitor text.",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "CPU.*high",
        },
        {
          field: { alertDescriptionPattern: true },
          title: "Alert Description",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "timeout|connection refused",
        },
        {
          field: { monitorNamePattern: true },
          title: "Monitor Name",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "prod-.*",
        },
        {
          field: { monitorDescriptionPattern: true },
          title: "Monitor Description",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "production|critical",
        },
        ...getCreatorTeamOwnerRuleActionFields<AlertOwnerRule>("alert"),
      ]}
      showRefreshButton={true}
    />
  );
};

const EpisodeRulesTable: FunctionComponent<RulesTableProps> = (
  props: RulesTableProps,
): ReactElement => {
  return (
    <RuleTable<AlertEpisodeOwnerRule>
      modelType={AlertEpisodeOwnerRule}
      viewRuleId={props.viewRuleId}
      listRoute={RuleViewPageUtil.getListRoute(
        PageMap.ALERTS_SETTINGS_OWNER_RULES,
      )}
      getRuleViewRoute={(rule: AlertEpisodeOwnerRule): Route => {
        return RuleViewPageUtil.getRuleViewRoute(
          PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW,
          rule,
        );
      }}
      id="alert-episode-owner-rules-table"
      name="Settings > Alert Episode Owner Rules"
      userPreferencesKey="alert-episode-owner-rules-table"
      saveFilterProps={{
        tableId: "alert-episode-owner-rules-table",
      }}
      isDeleteable={true}
      isEditable={true}
      isCreateable={true}
      showDuplicateButton={true}
      createEditModalWidth={ModalWidth.Large}
      cardProps={{
        title: "Alert Episode Owner Rules",
        description:
          "Auto-assign owner users and teams when matching alert episodes are created.",
      }}
      helpContent={{
        title: "How Alert Episode Owner Rules Work",
        description: "Match episodes and add owner users/teams automatically.",
        markdown: alertEpisodeOwnerDocumentation,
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
          field: { description: true },
          title: "Description",
          type: FieldType.Text,
        },
        {
          field: { isEnabled: true },
          title: "Status",
          type: FieldType.Boolean,
          getElement: (item: AlertEpisodeOwnerRule): ReactElement => {
            return <EnabledPill isEnabled={item.isEnabled} />;
          },
        },
      ]}
      formSteps={getOwnerRuleFormSteps<AlertEpisodeOwnerRule>()}
      formFields={[
        {
          field: { alertSeverities: true },
          title: "Alert Severities",
          stepId: "match-criteria",
          sectionTitle: "Match by Attributes",
          sectionDescription:
            "Filter episodes by severity and labels. Leave a filter empty to skip it.",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: AlertSeverity,
            labelField: "name",
            valueField: "_id",
            sort: {
              order: SortOrder.Ascending,
            },
          },
          required: false,
          placeholder: "Select Severities",
        },
        {
          field: { episodeLabels: true },
          title: "Episode Labels",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.MultiSelectDropdown,
          dropdownModal: {
            type: Label,
            labelField: "name",
            valueField: "_id",
          },
          required: false,
          placeholder: "Select Labels",
        },
        {
          field: { episodeTitlePattern: true },
          title: "Episode Title",
          stepId: "match-criteria",
          sectionTitle: "Match by Pattern",
          sectionDescription:
            "Case-insensitive regex matched against episode title and description.",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "CPU.*high",
        },
        {
          field: { episodeDescriptionPattern: true },
          title: "Episode Description",
          stepId: "match-criteria",
          fieldType: FormFieldSchemaType.Text,
          required: false,
          placeholder: "timeout|connection refused",
        },
        ...getOwnerRuleActionFields<AlertEpisodeOwnerRule>(),
      ]}
      showRefreshButton={true}
    />
  );
};

const AlertOwnerRulesPage: FunctionComponent<RuleSettingsPageProps> = (
  props: RuleSettingsPageProps,
): ReactElement => {
  /*
   * Routed as a rule's view page, the page shows only that rule, through
   * the table that lists it, instead of the tabs.
   */
  const alertRuleId: ObjectID | undefined = RuleViewPageUtil.getViewRuleId(
    props,
    AlertOwnerRule,
  );
  const episodeRuleId: ObjectID | undefined = RuleViewPageUtil.getViewRuleId(
    props,
    AlertEpisodeOwnerRule,
  );

  if (alertRuleId) {
    return <AlertRulesTable viewRuleId={alertRuleId} />;
  }

  if (episodeRuleId) {
    return <EpisodeRulesTable viewRuleId={episodeRuleId} />;
  }

  return (
    <Fragment>
      <Tabs
        label="Alert Owner Rules"
        tabs={[
          {
            name: "Alert Rules",
            children: <AlertRulesTable />,
          },
          {
            name: EPISODE_RULES_TAB,
            children: <EpisodeRulesTable />,
          },
        ]}
        onTabChange={() => {}}
      />
    </Fragment>
  );
};

export default AlertOwnerRulesPage;
