import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LabelsElement from "Common/UI/Components/Label/Labels";
import AffectedResourcesDisplay from "../../../Components/AffectedResources/AffectedResourcesDisplay";
import ChangeMonitorStatusToElement from "../../../Components/MonitorStatus/ChangeMonitorStatusToElement";
import AffectedResourcesPicker, {
  isAffectedResourcesPayload,
} from "../../../Components/AffectedResources/AffectedResourcesPicker";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import ModelDelete from "Common/UI/Components/ModelDelete/ModelDelete";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import ScheduledMaintenanceTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplate";
import ScheduledMaintenanceTemplateOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerTeam";
import ScheduledMaintenanceTemplateOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerUser";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Service from "Common/Models/DatabaseModels/Service";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import OwnersCard from "../../../Components/Owners/OwnersCard";
import StatusPagesElement from "../../../Components/StatusPage/StatusPagesElement";
import {
  TEMPLATE_TIMEZONE_DESCRIPTION,
  getFormSteps,
  getTemplateFormFields,
} from "./ScheduledMaintenanceTemplates";
import RecurringArrayViewElement from "Common/UI/Components/Events/RecurringArrayViewElement";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { MaintenanceSubscriberNotificationsLine } from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceReachLines";
import { MaintenanceReachRecord } from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceReach";
import OneUptimeDate from "Common/Types/Date";
import {
  LATE_TEMPLATE_EVENT,
  getTemplateNextEventAt,
  isTemplateEventLate,
} from "../../../Utils/ScheduledMaintenanceTemplateSchedule";

const TeamView: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  return (
    <Fragment>
      {/* ScheduledMaintenance View  */}
      <CardModelDetail<ScheduledMaintenanceTemplate>
        name="Scheduled Maintenance Template Details"
        cardProps={{
          title: "Scheduled Maintenance Template Details",
          description:
            "New events scheduled from this template start with these details. Events already scheduled from it keep their own.",
        }}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        formSteps={getFormSteps({
          isViewPage: true,
          excludeAffectedResources: true,
        })}
        formFields={getTemplateFormFields({
          isViewPage: true,
          excludeAffectedResources: true,
          templateId: modelId,
        })}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: ScheduledMaintenanceTemplate,
          id: "model-detail-ScheduledMaintenances",
          selectMoreFields: {
            shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
              true,
            shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
          },
          fields: [
            {
              field: {
                _id: true,
              },
              title: "Scheduled Maintenance Template ID",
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
              title: "Scheduled Maintenance Title",
              fieldType: FieldType.Text,
            },
            {
              field: {
                description: true,
              },
              title: "Scheduled Maintenance Description",
              fieldType: FieldType.Markdown,
            },
            {
              field: {
                statusPages: {
                  name: true,
                  _id: true,
                },
              },
              title: "Shown on Status Pages",
              fieldType: FieldType.Element,
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
                return (
                  <StatusPagesElement statusPages={item.statusPages || []} />
                );
              },
            },

            {
              field: {
                isRecurringEvent: true,
              },
              title: "Is Recurring Event",
              fieldType: FieldType.Boolean,
            },

            /*
             * The clock the schedule is read on (#10037): UTC on a template
             * saved before templates had one, until its Edit changes it.
             */
            {
              field: {
                timezone: true,
              },
              showIf: (item: ScheduledMaintenanceTemplate): boolean => {
                return Boolean(item.isRecurringEvent);
              },
              title: "Timezone",
              description: TEMPLATE_TIMEZONE_DESCRIPTION,
              fieldType: FieldType.Text,
            },

            {
              field: {
                firstEventScheduledAt: true,
              },
              showIf: (item: ScheduledMaintenanceTemplate): boolean => {
                return Boolean(item.isRecurringEvent);
              },
              title: "First Event Scheduled At",
              fieldType: FieldType.DateTime,
            },

            {
              field: {
                firstEventStartsAt: true,
              },
              title: "First Event Starts At",
              fieldType: FieldType.DateTime,
              showIf: (item: ScheduledMaintenanceTemplate): boolean => {
                return Boolean(item.isRecurringEvent);
              },
            },
            {
              field: {
                firstEventEndsAt: true,
              },
              title: "First Event Ends At",
              fieldType: FieldType.DateTime,
              showIf: (item: ScheduledMaintenanceTemplate): boolean => {
                return Boolean(item.isRecurringEvent);
              },
            },
            // As the templates list says it: only while the template recurs.
            {
              field: {
                scheduleNextEventAt: true,
              },
              title: "Next event will be automatically scheduled at",
              fieldType: FieldType.DateTime,
              showIf: (item: ScheduledMaintenanceTemplate): boolean => {
                return (
                  getTemplateNextEventAt(item) !== null &&
                  !isTemplateEventLate(item)
                );
              },
            },
            // In its place while an event that is due could not be created.
            {
              field: {
                scheduleNextEventAt: true,
              },
              title: "Recurring Event",
              fieldType: FieldType.Element,
              showIf: isTemplateEventLate,
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
                return (
                  <p
                    data-testid="template-event-late"
                    className="text-amber-700"
                  >
                    {translator.translateTemplate(LATE_TEMPLATE_EVENT, {
                      date: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                        getTemplateNextEventAt(item)!,
                      ),
                    })}
                  </p>
                );
              },
            },
            /*
             * The line the form's folded Subscriber Notifications section
             * shows, so the page and the form say it the same way: what is
             * true for the template's status pages and its switches (#9920).
             */
            {
              field: {
                shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
              },
              title: "Subscriber Notifications",
              fieldType: FieldType.Element,
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
                return (
                  <p data-testid="template-subscriber-notifications-summary">
                    <MaintenanceSubscriberNotificationsLine
                      values={item}
                      record={MaintenanceReachRecord.Template}
                    />
                  </p>
                );
              },
            },
            {
              field: {
                sendSubscriberNotificationsOnBeforeTheEvent: true,
              },
              title: "Reminders before the event",
              fieldType: FieldType.Element,
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
                return (
                  <RecurringArrayViewElement
                    value={item.sendSubscriberNotificationsOnBeforeTheEvent}
                    postfix=" before the event begins"
                    noItemsMessage={translator.translateText(
                      "No reminders configured",
                    )}
                  />
                );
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
              fieldType: FieldType.Element,
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
                return <LabelsElement labels={item["labels"] || []} />;
              },
            },
          ],
          modelId: modelId,
        }}
      />

      <CardModelDetail<ScheduledMaintenanceTemplate>
        name="Affected Resources"
        cardProps={{
          title: "Affected Resources",
          description:
            "Monitors, services and infrastructure that events created from this template should pre-populate.",
        }}
        createEditModalWidth={ModalWidth.Medium}
        isEditable={true}
        /*
         * Split as the template's create form is: the monitors on their own,
         * the status they change to right under them, and everything else
         * the events affect below.
         */
        formFields={[
          {
            field: {
              monitors: true,
            },
            title: "Monitors",
            description:
              "Search and attach the monitors that events created from this template should pre-populate.",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              values: FormValues<ScheduledMaintenanceTemplate>,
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
              currentValues: FormValues<ScheduledMaintenanceTemplate>,
              setNewFormValues: (
                values: FormValues<ScheduledMaintenanceTemplate>,
              ) => void,
            ) => {
              // Only the monitors are this picker's to write.
              if (isAffectedResourcesPayload(value)) {
                const payload: typeof value = value;
                queueMicrotask(() => {
                  setNewFormValues({
                    ...currentValues,
                    monitors: payload.monitors,
                  } as FormValues<ScheduledMaintenanceTemplate>);
                });
              }
            },
          },
          /*
           * Always asked here, monitors picked or not: a template's status
           * also applies to the monitors picked when an event is scheduled
           * from it, and to the events a recurring template schedules.
           */
          {
            field: {
              changeMonitorStatusTo: true,
            },
            title: "Change Monitor Status to",
            description:
              "The status the event's monitors change to while it is ongoing, including monitors picked when it is scheduled.",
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
              "Hosts, clusters, databases, cloud resources, network sites and other resources pre-populated on events from this template.",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              values: FormValues<ScheduledMaintenanceTemplate>,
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
                  proxmoxClusters={
                    values.proxmoxClusters as Array<ProxmoxCluster>
                  }
                  openStackClouds={
                    values.openStackClouds as Array<OpenStackCloud>
                  }
                  vmwareVCenters={values.vmwareVCenters as Array<VMwareVCenter>}
                  xcpNgPools={values.xcpNgPools as Array<XcpNgPool>}
                  cephClusters={values.cephClusters as Array<CephCluster>}
                  storageArrays={values.storageArrays as Array<StorageArray>}
                  dockerSwarmClusters={
                    values.dockerSwarmClusters as Array<DockerSwarmCluster>
                  }
                  iotFleets={values.iotFleets as Array<IoTFleet>}
                  databaseServers={
                    values.databaseServers as Array<DatabaseServer>
                  }
                  cloudResources={values.cloudResources as Array<CloudResource>}
                  networkSites={values.networkSites as Array<NetworkSite>}
                  services={values.services as Array<Service>}
                  resourceTypes={[
                    "Host",
                    "KubernetesCluster",
                    "DockerHost",
                    "PodmanHost",
                    "ProxmoxCluster",
                    "OpenStackCloud",
                    "VMwareVCenter",
                    "XcpNgPool",
                    "CephCluster",
                    "StorageArray",
                    "DockerSwarmCluster",
                    "IoTFleet",
                    "DatabaseServer",
                    "CloudResource",
                    "NetworkSite",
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
              currentValues: FormValues<ScheduledMaintenanceTemplate>,
              setNewFormValues: (
                values: FormValues<ScheduledMaintenanceTemplate>,
              ) => void,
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
                    proxmoxClusters: payload.proxmoxClusters,
                    openStackClouds: payload.openStackClouds,
                    vmwareVCenters: payload.vmwareVCenters,
                    xcpNgPools: payload.xcpNgPools,
                    cephClusters: payload.cephClusters,
                    storageArrays: payload.storageArrays,
                    dockerSwarmClusters: payload.dockerSwarmClusters,
                    iotFleets: payload.iotFleets,
                    databaseServers: payload.databaseServers,
                    cloudResources: payload.cloudResources,
                    networkSites: payload.networkSites,
                    services: payload.services,
                  } as FormValues<ScheduledMaintenanceTemplate>);
                });
              }
            },
          },
          /*
           * Hidden registrations so ModelForm.getSelectFields includes every
           * other affected-resource relation on load and submit (hosts is the
           * picker's anchor above).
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
            field: { proxmoxClusters: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { openStackClouds: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { vmwareVCenters: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { xcpNgPools: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { cephClusters: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { storageArrays: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { dockerSwarmClusters: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { iotFleets: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { databaseServers: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { cloudResources: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
          {
            field: { networkSites: true },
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
          modelType: ScheduledMaintenanceTemplate,
          id: "model-detail-scheduled-maintenance-template-affected-resources",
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
                proxmoxClusters: {
                  name: true,
                  _id: true,
                },
                openStackClouds: {
                  name: true,
                  _id: true,
                },
                vmwareVCenters: {
                  name: true,
                  _id: true,
                },
                xcpNgPools: {
                  name: true,
                  _id: true,
                },
                cephClusters: {
                  name: true,
                  _id: true,
                },
                storageArrays: {
                  name: true,
                  _id: true,
                },
                dockerSwarmClusters: {
                  name: true,
                  _id: true,
                },
                iotFleets: {
                  name: true,
                  _id: true,
                },
                databaseServers: {
                  name: true,
                  _id: true,
                },
                cloudResources: {
                  name: true,
                  _id: true,
                  cloudResourceKind: true,
                },
                networkSites: {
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
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
                return (
                  <AffectedResourcesDisplay
                    monitors={item.monitors || []}
                    hosts={item.hosts || []}
                    kubernetesClusters={item.kubernetesClusters || []}
                    dockerHosts={item.dockerHosts || []}
                    podmanHosts={item.podmanHosts || []}
                    proxmoxClusters={item.proxmoxClusters || []}
                    openStackClouds={item.openStackClouds || []}
                    vmwareVCenters={item.vmwareVCenters || []}
                    xcpNgPools={item.xcpNgPools || []}
                    cephClusters={item.cephClusters || []}
                    storageArrays={item.storageArrays || []}
                    dockerSwarmClusters={item.dockerSwarmClusters || []}
                    iotFleets={item.iotFleets || []}
                    databaseServers={item.databaseServers || []}
                    cloudResources={item.cloudResources || []}
                    networkSites={item.networkSites || []}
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
                  // Marked Archived: an event made from it changes none.
                  isArchived: true,
                },
              },
              title: "Change Monitor Status to",
              fieldType: FieldType.Entity,
              getElement: (
                item: ScheduledMaintenanceTemplate,
              ): ReactElement => {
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
       * Its owners, people and teams together, added and removed the way
       * the Owners pages and every owners field do.
       */}
      <OwnersCard<
        ScheduledMaintenanceTemplateOwnerUser,
        ScheduledMaintenanceTemplateOwnerTeam
      >
        resourceId={modelId}
        resourceIdField="scheduledMaintenanceTemplateId"
        resourceDisplayName="scheduled maintenance template"
        ownerUserModelType={ScheduledMaintenanceTemplateOwnerUser}
        ownerTeamModelType={ScheduledMaintenanceTemplateOwnerTeam}
        description="People and teams who own every event scheduled from this template. They are added as the event's owners and notified."
        emptyDescription="Add a teammate or a team to own every event scheduled from this template."
      />

      <ModelDelete
        modelType={ScheduledMaintenanceTemplate}
        modelId={Navigation.getLastParamAsObjectID()}
        onDeleteSuccess={() => {
          Navigation.navigate(
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES
              ] as Route,
              { modelId },
            ),
          );
        }}
      />
    </Fragment>
  );
};

export default TeamView;
