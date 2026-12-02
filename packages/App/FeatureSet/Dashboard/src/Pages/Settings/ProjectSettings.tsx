import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../PageComponentProps";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "Common/Models/DatabaseModels/Project";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import { BILLING_ENABLED } from "Common/UI/Config";
import DataResidencyUtil from "Common/Utils/Project/DataResidency";
import CustomerSupportAccessCard from "../../Components/Project/CustomerSupportAccessCard";
import RequireUniqueNamesCard from "../../Components/Project/RequireUniqueNamesCard";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import { isDashboardRecordingConfigured } from "../../Utils/DashboardRecording/DashboardRecordingConfig";
import { PROJECT_RECORDING_COPY } from "../../Components/DashboardRecording/DashboardRecordingCopy";
import EventName from "../../Utils/EventName";
import { mergeSavedProjectDetails } from "../../Utils/SelectedProjectSwitches";

const Settings: FunctionComponent<PageComponentProps> = (): ReactElement => {
  return (
    <Fragment>
      {/* Project Settings View  */}
      <CardModelDetail
        name="Project Details"
        cardProps={{
          title: "Project Details",
        }}
        isEditable={true}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Project Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Project Name",
            validation: {
              minLength: 2,
            },
            // Not the column's "Any friendly name of this object", written for the API.
            hideColumnDescription: true,
          },
        ]}
        onSaveSuccess={(savedProject: Project) => {
          const updatedProject: Project = mergeSavedProjectDetails(
            ProjectUtil.getCurrentProject(),
            savedProject,
          );
          ProjectUtil.setCurrentProject(updatedProject);
          GlobalEvents.dispatchEvent(EventName.PROJECT_UPDATED, {
            project: BaseModel.toJSON(updatedProject, Project),
          });
        }}
        modelDetailProps={{
          modelType: Project,
          id: "model-detail-project",
          fields: [
            {
              field: {
                _id: true,
              },
              title: "Project ID",
              fieldType: FieldType.ObjectID,
              /*
               * A card whose point is the ID: people come here to copy the
               * project ID - for the CLI's resource files, API requests,
               * support. Other cards put their record's ID on the small line
               * at their foot.
               */
              showIdAsField: true,
            },
            {
              field: {
                name: true,
              },
              title: "Project Name",
            },
            {
              field: {
                dataResidency: true,
              },
              title: "Data Residency",
              fieldType: FieldType.Text,
              /*
               * Set by OneUptime staff from the Admin Dashboard, never here -
               * which is why it is not in the edit form above. A project with
               * none shows no row rather than an empty one.
               */
              showIf: (project: Project): boolean => {
                return DataResidencyUtil.shouldShowInProjectSettings({
                  isBillingEnabled: BILLING_ENABLED,
                  dataResidency: project.dataResidency,
                });
              },
            },
          ],
          modelId: ProjectUtil.getCurrentProjectId()!,
        }}
      />

      {/*
       * Whether two monitors, templates or other records of one kind may
       * share a name (#10761): one switch that saves when flipped, and
       * under it the names the project already holds more than once, each
       * linked for renaming.
       */}
      <RequireUniqueNamesCard projectId={ProjectUtil.getCurrentProjectId()!} />

      {/*
       * Whether OneUptime's support team may open the project: one switch
       * that saves when flipped, and asks before it lets support in. Only
       * where OneUptime bills - a self-hosted install has no OneUptime
       * support team to let in.
       */}
      {BILLING_ENABLED && (
        <CustomerSupportAccessCard
          projectId={ProjectUtil.getCurrentProjectId()!}
        />
      )}

      {/*
       * Whether OneUptime may record members on the setup pages (#6834):
       * an admin's choice for an organisation that wants none of it. Only
       * on a server that records at all - OneUptime Cloud, once it is on.
       */}
      {isDashboardRecordingConfigured() && (
        <ModelSwitchCard<Project>
          modelType={Project}
          modelId={ProjectUtil.getCurrentProjectId()!}
          column="disableDashboardRecording"
          isInverted={true}
          cardTitle={PROJECT_RECORDING_COPY.cardTitle}
          cardDescription={PROJECT_RECORDING_COPY.cardDescription}
          title={PROJECT_RECORDING_COPY.title}
          getDescription={(isOn: boolean): string => {
            return isOn
              ? PROJECT_RECORDING_COPY.onDescription
              : PROJECT_RECORDING_COPY.offDescription;
          }}
          dataTestId="project-settings-dashboard-recording"
        />
      )}
    </Fragment>
  );
};

export default Settings;
