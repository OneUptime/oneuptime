import { PillTone } from "Common/UI/Components/Pill/PillTone";
import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill from "Common/UI/Components/Pill/Pill";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import IncidentReminderRule from "Common/Models/DatabaseModels/IncidentReminderRule";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import { Green } from "Common/Types/BrandColors";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import Label from "Common/Models/DatabaseModels/Label";
import LabelsElement from "Common/UI/Components/Label/Labels";
import ReminderStopStateText from "../../../Components/Reminders/ReminderStopStateText";
import ReminderTargetText from "../../../Components/Reminders/ReminderTargetText";
import {
  getReminderRuleActionFields,
  getReminderRuleFormSteps,
} from "../../../Utils/Form/EventRuleForm";

const documentationMarkdown: string = `
A reminder rule keeps reminding an incident's owners, as often as it says, until the incident is resolved or acknowledged.

## How It Works

- A new incident gets the first rule that matches it, from the top of the list down. Drag a rule by its handle to change its place; a new rule goes to the end.
- Its owners are reminded at the rule's interval while the incident is open, until the rule's **Stop Reminders When** says to stop.
- An incident no rule matches gets no reminders.

## Match Criteria

| Condition | Matches |
|-----------|---------|
| **Severities** | Incidents with one of these severities |
| **Labels** | Incidents with at least one of these labels |

## Stop Reminders When

| Answer | What it does |
|--------|--------------|
| **Resolved** | Keep reminding until the incident is resolved. A new rule starts here. |
| **Acknowledged** | Stop once someone acknowledges the incident. |
`;

const IncidentReminderRulesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <ModelTable<IncidentReminderRule>
        modelType={IncidentReminderRule}
        // Enable or Disable in each row's ⋯ menu: the one that changes the row.
        rowSwitch={{ column: "isEnabled" }}
        id="incident-reminder-rules-table"
        name="Settings > Incident Reminder Rules"
        userPreferencesKey="incident-reminder-rules-table"
        saveFilterProps={{
          tableId: "incident-reminder-rules-table",
        }}
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        cardProps={{
          title: "Reminder Rules",
          description:
            "Periodically remind incident owners while an incident is still open. Rules are evaluated in order — the first matching rule wins.",
        }}
        helpContent={{
          title: "How Incident Reminder Rules Work",
          description:
            "How often an open incident's owners are reminded, and until when.",
          markdown: documentationMarkdown,
        }}
        sortBy="order"
        sortOrder={SortOrder.Ascending}
        /*
         * The first rule that matches wins, so where a rule sits matters:
         * drag it up or down. A new rule goes to the end.
         */
        enableDragAndDrop={true}
        dragDropIndexField="order"
        selectMoreFields={{
          isEnabled: true,
          labels: {
            name: true,
            color: true,
          },
        }}
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Enabled",
            type: FieldType.Boolean,
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              reminderIntervalInMinutes: true,
            },
            title: "Reminder Interval (min)",
            type: FieldType.Number,
          },
          // The answer as the form words it, in the reader's language.
          {
            field: {
              stopRemindersOnState: true,
            },
            title: "Stop Reminders When",
            type: FieldType.Element,
            getElement: (item: IncidentReminderRule): ReactElement => {
              return (
                <ReminderStopStateText value={item.stopRemindersOnState} />
              );
            },
          },
          {
            field: {
              reminderTarget: true,
            },
            title: "Who to Remind",
            type: FieldType.Element,
            getElement: (item: IncidentReminderRule): ReactElement => {
              return <ReminderTargetText value={item.reminderTarget} />;
            },
          },
          {
            field: {
              labels: {
                name: true,
                color: true,
              },
            },
            title: "Labels",
            type: FieldType.Element,
            getElement: (item: IncidentReminderRule): ReactElement => {
              return <LabelsElement labels={item["labels"] || []} />;
            },
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Status",
            type: FieldType.Boolean,
            getElement: (item: IncidentReminderRule): ReactElement => {
              if (item.isEnabled) {
                return <Pill color={Green} text="Enabled" />;
              }
              return <Pill tone={PillTone.Paused} text="Disabled" />;
            },
          },
        ]}
        viewPageRoute={Navigation.getCurrentRoute()}
        formSteps={getReminderRuleFormSteps<IncidentReminderRule>()}
        formFields={[
          {
            field: {
              incidentSeverities: true,
            },
            title: "Incident Severities",
            stepId: "match-criteria",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: IncidentSeverity,
              labelField: "name",
              valueField: "_id",
              sort: {
                order: SortOrder.Ascending,
              },
            },
            required: false,
            placeholder: "Select Severities",
            description:
              "Only apply this rule to incidents with these severities. Leave empty to match incidents of any severity.",
          },
          {
            field: {
              labels: true,
            },
            title: "Labels",
            stepId: "match-criteria",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: Label,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Select Labels",
            description:
              "Only apply this rule to incidents with these labels. Leave empty to match incidents with any labels.",
          },
          ...getReminderRuleActionFields<IncidentReminderRule>("incident"),
        ]}
        showRefreshButton={true}
      />
    </Fragment>
  );
};

export default IncidentReminderRulesPage;
