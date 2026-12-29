import LabelsElement from "Common/UI/Components/Label/Labels";
import AffectedResourcesDisplay from "../../../Components/AffectedResources/AffectedResourcesDisplay";
import ChangeMonitorStatusToElement from "../../../Components/MonitorStatus/ChangeMonitorStatusToElement";
import ArchivableValuePill from "../../../Components/ArchivableValue/ArchivableValuePill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import OnCallDutyPoliciesView from "../../../Components/OnCallPolicy/OnCallPolicies";
import ProjectUtil from "Common/UI/Utils/Project";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import { Black } from "Common/Types/BrandColors";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentTemplate from "Common/Models/DatabaseModels/IncidentTemplate";
import IncidentTemplateOwnerTeam from "Common/Models/DatabaseModels/IncidentTemplateOwnerTeam";
import IncidentTemplateOwnerUser from "Common/Models/DatabaseModels/IncidentTemplateOwnerUser";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import Service from "Common/Models/DatabaseModels/Service";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import AffectedResourcesPicker, {
  isAffectedResourcesPayload,
} from "../../../Components/AffectedResources/AffectedResourcesPicker";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  IsStateOffered,
  useStatesForFormLabels,
} from "../../../Components/EventView/useOfferedStates";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPagesElement from "../../../Components/StatusPage/StatusPagesElement";
import IncidentStatusPageScopeCopy from "../../../Components/Incident/IncidentStatusPageScopeCopy";
import {
  TranslatedScopeNotice,
  TranslatedScopeText,
} from "../../../Components/Incident/IncidentStatusPageScopeNotices";
import { isScopedToDeletedStatusPages } from "../../../Components/Incident/IncidentStatusPageScopeForm";
import IncidentCustomField from "Common/Models/DatabaseModels/IncidentCustomField";
import CustomFieldsDetail from "Common/UI/Components/CustomFields/CustomFieldsDetail";
import IncidentCustomFieldsCopy from "../../../Components/Incident/IncidentCustomFieldsCopy";
import IncidentCustomFieldSettingsCard from "../../../Components/Incident/IncidentCustomFieldSettingsCard";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import OwnersCard from "../../../Components/Owners/OwnersCard";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

const TeamView: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();

  // Initial State offers what the labels picked beside it allow (#13775).
  const isStateOffered: IsStateOffered<IncidentTemplate> =
    useStatesForFormLabels<IncidentTemplate>(StateListType.IncidentState);
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const currentProjectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  /*
   * The initial state and the labels fold under More fields at the end of
   * Incident Details, as on the template's create form.
   */
  const advancedSection: FormFieldCollapsibleSection<IncidentTemplate> =
    getAdvancedFormSection<IncidentTemplate>();

  return (
    <Fragment>
      {/* Incident View  */}
      <CardModelDetail<IncidentTemplate>
        name="Incident Template Details"
        cardProps={{
          title: "Incident Template Details",
          description:
            "New incidents declared from this template start with these details. Incidents already declared from it keep their own.",
        }}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        formSteps={[
          {
            title: "Template Info",
            id: "template-info",
          },
          {
            title: "Incident Details",
            id: "incident-details",
          },
          {
            title: "On-Call",
            id: "on-call",
          },
        ]}
        formFields={[
          {
            field: {
              templateName: true,
            },
            title: "Template Name",
            fieldType: FormFieldSchemaType.Text,
            stepId: "template-info",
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
            fieldType: FormFieldSchemaType.Text,
            stepId: "template-info",
            required: true,
            placeholder: "Template Description",
            validation: {
              minLength: 2,
            },
          },
          {
            field: {
              title: true,
            },
            title: "Title",
            fieldType: FormFieldSchemaType.Text,
            stepId: "incident-details",
            required: true,
            placeholder: "Incident Title",
            validation: {
              minLength: 2,
            },
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            stepId: "incident-details",
            fieldType: FormFieldSchemaType.Markdown,
            required: false,
          },
          {
            field: {
              incidentSeverity: true,
            },
            title: "Incident Severity",
            stepId: "incident-details",
            description: "How serious is it?",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: IncidentSeverity,
              labelField: "name",
              valueField: "_id",
              sort: {
                order: SortOrder.Ascending,
              },
            },
            required: false,
            placeholder: "Incident Severity",
          },
          {
            field: {
              initialIncidentState: true,
            },
            title: "Initial Incident State",
            stepId: "incident-details",
            description:
              "The state incidents from this template start in. Leave empty for the usual one; starting acknowledged or resolved pages no one.",
            fieldType: FormFieldSchemaType.Dropdown,
            // In the same order, with the same colours, as on create.
            dropdownModal: {
              type: IncidentState,
              labelField: "name",
              valueField: "_id",
              sort: {
                order: SortOrder.Ascending,
              },
              isOptionOffered: isStateOffered,
            },
            required: false,
            placeholder: "The usual starting state",
            collapsibleSection: advancedSection,
          },
          /*
           * Folded under More fields at the end of Incident Details, beside
           * the initial state, as on the template's create form and on
           * Declare Incident.
           */
          getLabelsFormField<IncidentTemplate>({
            stepId: "incident-details",
            description:
              "Incidents declared from this template start with these labels.",
            collapsibleSection: advancedSection,
          }),
          {
            field: {
              onCallDutyPolicies: true,
            },
            title: "On-Call Policy",
            stepId: "on-call",
            description:
              "The on-call policies to page as soon as the incident is declared.",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: OnCallDutyPolicy,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Select on-call policies",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: IncidentTemplate,
          id: "model-detail-incidents",
          fields: [
            {
              field: {
                _id: true,
              },
              title: "Incident Template ID",
              fieldType: FieldType.ObjectID,
            },
            {
              field: {
                templateName: true,
              },
              title: "Template Name",
              fieldType: FieldType.Text,
            },
            {
              field: {
                templateDescription: true,
              },
              title: "Template Description",
              fieldType: FieldType.Text,
            },
            {
              field: {
                title: true,
              },
              title: "Incident Title",
              fieldType: FieldType.Text,
            },

            {
              field: {
                incidentSeverity: {
                  color: true,
                  name: true,
                  // Marked Archived: an incident declared from it picks another.
                  isArchived: true,
                },
              },
              title: "Incident Severity",
              fieldType: FieldType.Entity,
              getElement: (item: IncidentTemplate): ReactElement => {
                if (!item["incidentSeverity"]) {
                  return (
                    <p>{translator.translateText("No incident severity.")}</p>
                  );
                }

                return (
                  <ArchivableValuePill
                    color={item.incidentSeverity.color || Black}
                    name={item.incidentSeverity.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.IncidentSeverity,
                      item.incidentSeverity.name,
                    )}
                    isArchived={item.incidentSeverity.isArchived}
                  />
                );
              },
            },
            {
              field: {
                initialIncidentState: {
                  color: true,
                  name: true,
                  // Marked Archived: an incident declared from it starts as usual.
                  isArchived: true,
                },
              },
              title: "Initial Incident State",
              fieldType: FieldType.Entity,
              getElement: (item: IncidentTemplate): ReactElement => {
                // Empty: what the form's placeholder says it means.
                if (!item["initialIncidentState"]) {
                  return (
                    <p>
                      {translator.translateText("The usual starting state.")}
                    </p>
                  );
                }

                return (
                  <ArchivableValuePill
                    color={item.initialIncidentState.color || Black}
                    name={item.initialIncidentState.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.IncidentState,
                      item.initialIncidentState.name,
                    )}
                    isArchived={item.initialIncidentState.isArchived}
                  />
                );
              },
            },
            {
              field: {
                onCallDutyPolicies: {
                  name: true,
                  _id: true,
                },
              },
              title: "On-Call Policies",
              fieldType: FieldType.Element,
              getElement: (item: IncidentTemplate): ReactElement => {
                return (
                  <OnCallDutyPoliciesView
                    onCallPolicies={item["onCallDutyPolicies"] || []}
                  />
                );
              },
            },
            {
              field: {
                createdAt: true,
              },
              title: "Created At",
              fieldType: FieldType.DateTime,
            },
            {
              field: {
                labels: {
                  name: true,
                  color: true,
                },
              },
              title: "Labels",
              fieldType: FieldType.Element,
              getElement: (item: IncidentTemplate): ReactElement => {
                return <LabelsElement labels={item["labels"] || []} />;
              },
            },
          ],
          modelId: modelId,
        }}
      />

      <CardModelDetail<IncidentTemplate>
        name="Affected Resources"
        cardProps={{
          title: "Affected Resources",
          description:
            "Monitors, hosts, Kubernetes clusters, Docker hosts, and services that incidents created from this template should pre-populate.",
        }}
        createEditModalWidth={ModalWidth.Medium}
        isEditable={true}
        /*
         * Split as Declare Incident and the template's create wizard are:
         * the monitors on their own, the status they change to right under
         * them, and everything else the incidents affect below.
         */
        formFields={[
          {
            field: {
              monitors: true,
            },
            title: "Monitors",
            description:
              "Search and attach the monitors that incidents created from this template should pre-populate.",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              values: FormValues<IncidentTemplate>,
              elementProps: CustomElementProps,
            ) => {
              return (
                <AffectedResourcesPicker
                  monitors={values.monitors as Array<Monitor>}
                  resourceTypes={["Monitor"]}
                  placeholder="Search monitors..."
                  ariaLabelledby={elementProps.ariaLabelledby}
                  onChange={(payload: unknown) => {
                    elementProps.onChange?.(payload);
                  }}
                />
              );
            },
            onChange: (
              value: unknown,
              currentValues: FormValues<IncidentTemplate>,
              setNewFormValues: (values: FormValues<IncidentTemplate>) => void,
            ) => {
              // Only the monitors are this picker's to write.
              if (isAffectedResourcesPayload(value)) {
                const payload: typeof value = value;
                queueMicrotask(() => {
                  setNewFormValues({
                    ...currentValues,
                    monitors: payload.monitors,
                  } as FormValues<IncidentTemplate>);
                });
              }
            },
          },
          /*
           * Always asked here, monitors picked or not: a template's status
           * also applies to the monitors picked when an incident is
           * declared from it.
           */
          {
            field: {
              changeMonitorStatusTo: true,
            },
            title: "Change Monitor Status to",
            description:
              "The status the incident's monitors change to, including monitors picked when it is declared.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: MonitorStatus,
              labelField: "name",
              valueField: "_id",
              sort: {
                priority: SortOrder.Ascending,
              },
            },
            required: false,
            placeholder: "Monitor Status",
          },
          {
            // Anchored on `hosts`; the payload is split back below.
            field: {
              hosts: true,
            },
            title: "Other Affected Resources",
            description:
              "Search and attach hosts, Kubernetes clusters, Docker hosts, or services that incidents created from this template should pre-populate.",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              values: FormValues<IncidentTemplate>,
              elementProps: CustomElementProps,
            ) => {
              return (
                <AffectedResourcesPicker
                  hosts={values.hosts as Array<Host>}
                  kubernetesClusters={
                    values.kubernetesClusters as Array<KubernetesCluster>
                  }
                  dockerHosts={values.dockerHosts as Array<DockerHost>}
                  podmanHosts={values.podmanHosts as Array<PodmanHost>}
                  services={values.services as Array<Service>}
                  resourceTypes={[
                    "Host",
                    "KubernetesCluster",
                    "DockerHost",
                    "PodmanHost",
                    "Service",
                  ]}
                  ariaLabelledby={elementProps.ariaLabelledby}
                  onChange={(payload: unknown) => {
                    elementProps.onChange?.(payload);
                  }}
                />
              );
            },
            onChange: (
              value: unknown,
              currentValues: FormValues<IncidentTemplate>,
              setNewFormValues: (values: FormValues<IncidentTemplate>) => void,
            ) => {
              // The monitors are the other picker's: not written here.
              if (isAffectedResourcesPayload(value)) {
                const payload: typeof value = value;
                queueMicrotask(() => {
                  setNewFormValues({
                    ...currentValues,
                    hosts: payload.hosts,
                    kubernetesClusters: payload.kubernetesClusters,
                    dockerHosts: payload.dockerHosts,
                    podmanHosts: payload.podmanHosts,
                    services: payload.services,
                  } as FormValues<IncidentTemplate>);
                });
              }
            },
          },
          /*
           * Hidden registrations so ModelForm.getSelectFields includes
           * kubernetesClusters/dockerHosts/podmanHosts/services on load and
           * submit (hosts is the picker's anchor above).
           */
          {
            field: { kubernetesClusters: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { dockerHosts: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { podmanHosts: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { services: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: IncidentTemplate,
          id: "model-detail-incident-template-affected-resources",
          fields: [
            {
              field: {
                monitors: {
                  name: true,
                  _id: true,
                },
                hosts: {
                  name: true,
                  _id: true,
                },
                kubernetesClusters: {
                  name: true,
                  _id: true,
                },
                dockerHosts: {
                  name: true,
                  _id: true,
                },
                podmanHosts: {
                  name: true,
                  _id: true,
                },
                services: {
                  name: true,
                  _id: true,
                  serviceColor: true,
                },
              },
              title: "",
              fieldType: FieldType.Element,
              getElement: (item: IncidentTemplate): ReactElement => {
                return (
                  <AffectedResourcesDisplay
                    monitors={item.monitors || []}
                    hosts={item.hosts || []}
                    kubernetesClusters={item.kubernetesClusters || []}
                    dockerHosts={item.dockerHosts || []}
                    podmanHosts={item.podmanHosts || []}
                    services={item.services || []}
                  />
                );
              },
            },
            // What its Edit asks under the monitors, shown with them.
            {
              field: {
                changeMonitorStatusTo: {
                  name: true,
                  color: true,
                  // Marked Archived: an incident declared from it changes none.
                  isArchived: true,
                },
              },
              title: "Change Monitor Status to",
              fieldType: FieldType.Entity,
              getElement: (item: IncidentTemplate): ReactElement => {
                return (
                  <ChangeMonitorStatusToElement
                    monitorStatus={item.changeMonitorStatusTo}
                  />
                );
              },
            },
          ],
          modelId: modelId,
        }}
      />

      {/*
       * The status pages incidents declared from this template are limited
       * to. Its own card: the one above already reads six lists.
       */}
      <CardModelDetail<IncidentTemplate>
        name="Incident Template > Status Page Scope"
        cardProps={{
          title: IncidentStatusPageScopeCopy.settingsCardTitle,
          description: IncidentStatusPageScopeCopy.templatePickerDescription,
        }}
        isEditable={true}
        editButtonText={IncidentStatusPageScopeCopy.settingsEditButton}
        formFields={[
          {
            field: {
              statusPages: true,
            },
            title: IncidentStatusPageScopeCopy.pickerTitle,
            description: IncidentStatusPageScopeCopy.templatePickerDescription,
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: StatusPage,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: IncidentStatusPageScopeCopy.pickerPlaceholder,
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: IncidentTemplate,
          id: "model-detail-incident-template-status-page-scope",
          fields: [
            {
              field: {
                statusPages: {
                  name: true,
                  _id: true,
                },
              },
              title: IncidentStatusPageScopeCopy.scopeFieldTitle,
              fieldType: FieldType.Element,
              getElement: (item: IncidentTemplate): ReactElement => {
                const statusPages: Array<StatusPage> = item.statusPages || [];

                /*
                 * Limited to pages that have all been deleted since: the
                 * flag stays, so say what that means for its incidents.
                 */
                if (
                  isScopedToDeletedStatusPages({
                    isScopedToStatusPages: item.isScopedToStatusPages,
                    statusPages: statusPages,
                  })
                ) {
                  return (
                    <TranslatedScopeNotice
                      text={
                        IncidentStatusPageScopeCopy.templateScopedToDeletedPagesWarning
                      }
                      dataTestId="incident-template-scoped-to-deleted-pages"
                    />
                  );
                }

                if (statusPages.length === 0) {
                  return (
                    <TranslatedScopeText
                      className="text-sm text-gray-500"
                      text={IncidentStatusPageScopeCopy.noScopeSummary}
                    />
                  );
                }

                return <StatusPagesElement statusPages={statusPages} />;
              },
            },
          ],
          selectMoreFields: {
            isScopedToStatusPages: true,
          },
          modelId: modelId,
        }}
      />

      {/*
       * The custom field values incidents declared from this template start
       * with. Nothing is shown to a project with no incident custom fields,
       * or none on its plan.
       */}
      {currentProjectId ? (
        <CustomFieldsDetail
          title={IncidentCustomFieldsCopy.templateCustomFieldsCardTitle}
          description={
            IncidentCustomFieldsCopy.templateCustomFieldsCardDescription
          }
          modelType={IncidentTemplate}
          customFieldType={IncidentCustomField}
          name="Incident Template Custom Fields"
          projectId={currentProjectId}
          modelId={modelId}
          hideIfEmpty={true}
        />
      ) : (
        <></>
      )}

      {/*
       * Which of those fields the Details step asks for, and requires, when
       * an incident is declared from this template ("Custom Fields on
       * Create"). Also nothing when the project has no incident custom
       * fields.
       */}
      <IncidentCustomFieldSettingsCard modelId={modelId} />

      {/*
       * Its owners, people and teams together, added and removed the way
       * the Owners pages and every owners field do.
       */}
      <OwnersCard<IncidentTemplateOwnerUser, IncidentTemplateOwnerTeam>
        resourceId={modelId}
        resourceIdField="incidentTemplateId"
        resourceDisplayName="incident template"
        ownerUserModelType={IncidentTemplateOwnerUser}
        ownerTeamModelType={IncidentTemplateOwnerTeam}
        description="People and teams who own every incident declared from this template. They are added as the incident's owners and notified."
        emptyDescription="Add a teammate or a team to own every incident declared from this template."
      />

      <ModelDelete
        modelType={IncidentTemplate}
        modelId={Navigation.getLastParamAsObjectID()}
        onDeleteSuccess={() => {
          Navigation.navigate(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES] as Route,
              { modelId },
            ),
          );
        }}
      />
    </Fragment>
  );
};

export default TeamView;
