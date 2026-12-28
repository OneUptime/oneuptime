import ProjectUtil from "Common/UI/Utils/Project";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import PageComponentProps from "../../PageComponentProps";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import ScheduledMaintenanceNoteTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceNoteTemplate";
import NoteTemplateFormCopy from "../../../Components/NoteTemplate/NoteTemplateFormCopy";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const ScheduledMaintenanceNoteTemplates: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <ModelTable<ScheduledMaintenanceNoteTemplate>
        modelType={ScheduledMaintenanceNoteTemplate}
        id="incident-templates-table"
        name="Settings > Scheduled Maintenance Templates"
        isDeleteable={true}
        isEditable={false}
        isCreateable={true}
        isViewable={true}
        userPreferencesKey="scheduled-maintenance-note-templates-table"
        saveFilterProps={{
          tableId: "scheduled-maintenance-note-templates-table",
        }}
        cardProps={{
          title: "Public or Private Note Templates for Maintenance Events",
          description:
            "Ready-made text for maintenance updates. Pick one when writing a public or private note on a maintenance event, or when changing its state, and edit it before posting.",
        }}
        noItemsMessage={"No note templates yet."}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        showViewIdButton={true}
        /*
         * One page: the template's name and description, then the note.
         * Three rows walk no steps (LongFormStepsGuard).
         */
        formFields={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Template Name",
            validation: {
              minLength: 2,
            },
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Template Description",
            fieldType: FormFieldSchemaType.LongText,
            required: true,
            placeholder: "Template Description",
            validation: {
              minLength: 2,
            },
          },
          {
            field: {
              note: true,
            },
            title: NoteTemplateFormCopy.noteFieldTitle,
            description: NoteTemplateFormCopy.noteFieldDescription,
            fieldType: FormFieldSchemaType.Markdown,
            required: true,
            validation: {
              minLength: 2,
            },
          },
        ]}
        showRefreshButton={true}
        /*
         * The list's own route, never the page's: this list is also a tab of
         * a settings page with a route of its own, where View would build
         * "<that page>/<id>", a URL no route matches, and open a blank page.
         */
        viewPageRoute={RouteUtil.populateRouteParams(
          RouteMap[
            PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES
          ] as Route,
        )}
        filters={[
          {
            field: {
              templateName: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Description",
            type: FieldType.LongText,
          },
        ]}
        columns={[
          {
            field: {
              templateName: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              templateDescription: true,
            },
            title: "Description",
            type: FieldType.LongText,
          },
        ]}
      />
    </Fragment>
  );
};

export default ScheduledMaintenanceNoteTemplates;
