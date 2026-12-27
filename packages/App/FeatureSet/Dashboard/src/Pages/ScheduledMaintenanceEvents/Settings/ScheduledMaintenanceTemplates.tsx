import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ProjectUtil from "Common/UI/Utils/Project";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import PageComponentProps from "../../PageComponentProps";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ScheduledMaintenanceTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplate";
import ScheduledMaintenanceTemplateOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerTeam";
import ScheduledMaintenanceTemplateOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerUser";
import OwnersCell from "../../../Components/ResourceOwners/OwnersCell";
import useResourceOwners from "../../../Components/ResourceOwners/useResourceOwners";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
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
import Service from "Common/Models/DatabaseModels/Service";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import AffectedResourcesPicker, {
  isAffectedResourcesPayload,
} from "../../../Components/AffectedResources/AffectedResourcesPicker";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import { FormStep } from "Common/UI/Components/Forms/Types/FormStep";
import RecurringFieldElement from "Common/UI/Components/Events/RecurringFieldElement";
import Recurring from "Common/Types/Events/Recurring";
import OneUptimeDate from "Common/Types/Date";
import RecurringArrayFieldElement from "Common/UI/Components/Events/RecurringArrayFieldElement";
import getOwnersFormField from "Common/UI/Components/PeoplePicker/OwnersFormField";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  MaintenanceNotifyOptionsReason,
  getSubscriberNotificationsSection,
} from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceReachLines";
import { MaintenanceReachRecord } from "../../../Components/ScheduledMaintenance/ScheduledMaintenanceReach";
import { SCHEDULED_NOTIFICATION_DESCRIPTION } from "../../../Components/ScheduledMaintenance/ScheduledMaintenancePublishing";
import { getMaintenanceStatusPagesFormField } from "../../../Components/ScheduledMaintenance/MaintenanceStatusPagesFormField";
import ObjectID from "Common/Types/ObjectID";
import {
  LATE_TEMPLATE_EVENT,
  getTemplateNextEventAt,
  isTemplateEventLate,
} from "../../../Utils/ScheduledMaintenanceTemplateSchedule";
import MaintenanceTemplateSchedule from "Common/Types/ScheduledMaintenance/MaintenanceTemplateSchedule";
import TimezoneUtil from "Common/UI/Utils/Timezone";

// What the template's time zone does, under its picker and on its page.
export const TEMPLATE_TIMEZONE_DESCRIPTION: string = translationKey(
  "Events from this template keep the same time of day in this timezone all year, also after the clocks change.",
);

/*
 * A template is an event to schedule again and again, so its form walks the
 * steps of Create Maintenance Event - Event, Resources Affected
 * (Components/ScheduledMaintenance/ScheduledMaintenanceForm) - with the
 * template's own name and description in front and its recurring schedule
 * at the end. Its view page edits the resources and the owners in cards of
 * their own, so its Edit leaves those out, and calls the step that is left
 * with the status pages and subscriber notifications "Status Pages".
 *
 * Built once: BasicForm folds the fields next to each other that carry the
 * same section.
 */
const advancedSection: FormFieldCollapsibleSection<ScheduledMaintenanceTemplate> =
  getAdvancedFormSection<ScheduledMaintenanceTemplate>();

const subscriberNotificationsSection: FormFieldCollapsibleSection<ScheduledMaintenanceTemplate> =
  getSubscriberNotificationsSection<ScheduledMaintenanceTemplate>();

// The recurring schedule is asked for, and needed, only for a recurring template.
const isRecurring: (
  model: FormValues<ScheduledMaintenanceTemplate>,
) => boolean = (model: FormValues<ScheduledMaintenanceTemplate>): boolean => {
  return Boolean(model.isRecurringEvent);
};

type GetTemplateFormFieldsFunction = (data: {
  isViewPage: boolean;
  excludeAffectedResources?: boolean;
  /*
   * The template being edited, on its view page: that Edit leaves the
   * resources out, so the status pages showing its monitors are suggested
   * from the template's own.
   */
  templateId?: ObjectID | undefined;
}) => ModelField<ScheduledMaintenanceTemplate>[];

export const getTemplateFormFields: GetTemplateFormFieldsFunction = (data: {
  isViewPage: boolean;
  excludeAffectedResources?: boolean;
  templateId?: ObjectID | undefined;
}): ModelField<ScheduledMaintenanceTemplate>[] => {
  let fields: ModelField<ScheduledMaintenanceTemplate>[] = [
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
      fieldType: FormFieldSchemaType.LongText,
      stepId: "template-info",
      required: false,
      placeholder: "Template Description",
    },
    {
      field: {
        title: true,
      },
      title: "Title",
      stepId: "event",
      fieldType: FormFieldSchemaType.Text,
      required: true,
      placeholder: "Event Title",
      validation: {
        minLength: 2,
      },
    },
    // Optional, as on the event itself.
    {
      field: {
        description: true,
      },
      title: "Description",
      stepId: "event",
      fieldType: FormFieldSchemaType.Markdown,
      required: false,
    },
  ];

  /*
   * Owners and labels, folded under Advanced at the end of the Event step.
   * The view page lists the owners in a card of its own, so its Edit leaves
   * them out.
   */
  if (!data.isViewPage) {
    fields = fields.concat([
      // ScheduledMaintenanceTemplateService adds them as the template's owners.
      getOwnersFormField<ScheduledMaintenanceTemplate>({
        stepId: "event",
        description:
          "Who owns events scheduled from this template. They receive updates they turned on in Notification Settings.",
        collapsibleSection: advancedSection,
      }),
    ]);
  }

  fields = fields.concat([
    getLabelsFormField<ScheduledMaintenanceTemplate>({
      stepId: "event",
      collapsibleSection: advancedSection,
      description:
        "Events scheduled from this template start with these labels.",
    }),
  ]);

  /*
   * Split as Create Maintenance Event is: the monitors on their
   * own, the status they change to right under them, and everything else
   * the events affect below.
   */
  if (!data.excludeAffectedResources) {
    fields = fields.concat([
      {
        field: {
          monitors: true,
        },
        title: "Monitors",
        stepId: "resources-affected",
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
       * Always asked here, monitors picked or not: a template's status also
       * applies to the monitors picked when an event is scheduled from it -
       * where Create Maintenance Event shows it once the first
       * monitor is picked - and to the events a recurring template
       * schedules by itself.
       */
      {
        field: {
          changeMonitorStatusTo: true,
        },
        title: "Change Monitor Status to",
        stepId: "resources-affected",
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
        stepId: "resources-affected",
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
              proxmoxClusters={values.proxmoxClusters as Array<ProxmoxCluster>}
              openStackClouds={values.openStackClouds as Array<OpenStackCloud>}
              vmwareVCenters={values.vmwareVCenters as Array<VMwareVCenter>}
              xcpNgPools={values.xcpNgPools as Array<XcpNgPool>}
              cephClusters={values.cephClusters as Array<CephCluster>}
              storageArrays={values.storageArrays as Array<StorageArray>}
              dockerSwarmClusters={
                values.dockerSwarmClusters as Array<DockerSwarmCluster>
              }
              iotFleets={values.iotFleets as Array<IoTFleet>}
              databaseServers={values.databaseServers as Array<DatabaseServer>}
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
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { dockerHosts: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { podmanHosts: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { proxmoxClusters: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { openStackClouds: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { vmwareVCenters: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { xcpNgPools: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { cephClusters: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { storageArrays: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { dockerSwarmClusters: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { iotFleets: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { databaseServers: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { cloudResources: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { networkSites: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
      {
        field: { services: true },
        stepId: "resources-affected",
        title: "",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        showIf: () => {
          return false;
        },
      },
    ]);
  }

  fields = fields.concat([
    /*
     * Under it, the pages that show the affected monitors, one click to add:
     * the form's own monitors, or on the view page's Edit (which leaves the
     * resources to their own card) the template's.
     */
    getMaintenanceStatusPagesFormField<ScheduledMaintenanceTemplate>({
      stepId: "resources-affected",
      isTemplate: true,
      monitorsOf:
        data.excludeAffectedResources && data.templateId
          ? {
              modelType: ScheduledMaintenanceTemplate,
              modelId: data.templateId,
            }
          : undefined,
    }),
    /*
     * Folded to one line that says what happens; it opens by itself on a
     * template that keeps subscribers quiet or sends reminders.
     */
    /*
     * As on the event's own Create form: the 'scheduled' notification goes
     * out when the event shows on its status pages, and the start and end
     * boxes say what they are in their names - their columns' own help
     * ("this event event is changed to ongoing?") only repeated them.
     */
    {
      field: {
        shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
      },
      title: "When the event is scheduled",
      description: SCHEDULED_NOTIFICATION_DESCRIPTION,
      stepId: "resources-affected",
      collapsibleSection: subscriberNotificationsSection,
      fieldType: FormFieldSchemaType.Checkbox,
      defaultValue: true,
      required: false,
    },
    {
      field: {
        shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing: true,
      },
      title: "When the event starts",
      hideColumnDescription: true,
      stepId: "resources-affected",
      collapsibleSection: subscriberNotificationsSection,
      fieldType: FormFieldSchemaType.Checkbox,
      defaultValue: true,
      required: false,
    },
    {
      field: {
        shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
      },
      title: "When the event ends",
      hideColumnDescription: true,
      stepId: "resources-affected",
      collapsibleSection: subscriberNotificationsSection,
      fieldType: FormFieldSchemaType.Checkbox,
      defaultValue: true,
      required: false,
      /*
       * Under the three moments: why an event made from it would tell
       * nobody - no status page picked, the pages picked hide maintenance
       * events or send nothing (#9920).
       */
      getFooterElement: (
        values: FormValues<ScheduledMaintenanceTemplate>,
      ): ReactElement => {
        return (
          <MaintenanceNotifyOptionsReason
            values={values}
            record={MaintenanceReachRecord.Template}
          />
        );
      },
    },
    {
      field: {
        sendSubscriberNotificationsOnBeforeTheEvent: true,
      },
      stepId: "resources-affected",
      collapsibleSection: subscriberNotificationsSection,
      title: "Reminders before the event",
      description:
        "Remind subscribers before the event starts, for example 1 day before.",
      fieldType: FormFieldSchemaType.CustomComponent,
      getCustomElement: (
        value: FormValues<ScheduledMaintenanceTemplate>,
        props: CustomElementProps,
      ) => {
        return (
          <RecurringArrayFieldElement
            {...props}
            initialValue={
              value.sendSubscriberNotificationsOnBeforeTheEvent as Array<Recurring>
            }
          />
        );
      },
      required: false,
    },
  ]);

  /*
   * The schedule, in two steps once Recurring Event is on: how often and on
   * which clock, then the first event's times - six fields on one step
   * would overload it (Docs/ux/README.md#steps). Every later event is the
   * first one moved on whole intervals of the template's time zone, so a
   * 02:00 window stays at 02:00 there when the clocks change and a monthly
   * one keeps its day of the month (MaintenanceTemplateSchedule, #10037).
   */
  fields = fields.concat([
    {
      field: {
        isRecurringEvent: true,
      },
      title: "Recurring Event",
      stepId: "recurring",
      fieldType: FormFieldSchemaType.Toggle,
      /*
       * Turning Recurring Event on starts How often should this event recur?
       * on every 1 week (most maintenance windows are weekly) whenever the
       * template has no interval yet - both on Create and when turning an
       * existing non-recurring template recurring in Edit (#10082) - and
       * starts Timezone on the reader's own time zone if none is set yet. A
       * template that stays non-recurring stores no interval, and an
       * existing interval or time zone is kept.
       */
      onChange: (
        value: unknown,
        currentFormValues: FormValues<ScheduledMaintenanceTemplate>,
        setNewFormValues: (
          values: FormValues<ScheduledMaintenanceTemplate>,
        ) => void,
      ) => {
        if (value === true) {
          const updated: FormValues<ScheduledMaintenanceTemplate> = {
            ...currentFormValues,
          };
          let hasUpdates: boolean = false;

          if (!currentFormValues.recurringInterval) {
            updated.recurringInterval =
              MaintenanceTemplateSchedule.getDefaultRecurringInterval();
            hasUpdates = true;
          }

          if (!currentFormValues.timezone) {
            updated.timezone = OneUptimeDate.getCurrentTimezone();
            hasUpdates = true;
          }

          if (hasUpdates) {
            setNewFormValues(updated);
          }
        }
      },
    },
    {
      field: {
        recurringInterval: true,
      },
      title: "How often should this event recur?",
      stepId: "recurring",
      showIf: isRecurring,
      required: isRecurring,
      /*
       * Every unit the picker offers - all of EventInterval
       * (RecurringFieldElement) - in its order, as one sentence translated
       * whole. Common's ScheduledMaintenanceTemplateForm test fails when
       * EventInterval gains a unit this leaves out.
       */
      description: "A number and a unit: hours, days, weeks, months or years.",
      fieldType: FormFieldSchemaType.CustomComponent,
      getCustomElement: (
        value: FormValues<ScheduledMaintenanceTemplate>,
        props: CustomElementProps,
      ) => {
        return (
          <RecurringFieldElement
            {...props}
            initialValue={value.recurringInterval as Recurring}
          />
        );
      },
    },
    /*
     * The clock the schedule is read on. A new template starts on the
     * reader's own time zone - the clock the dates below are typed on - so
     * nobody has to touch it; a template saved before templates had one
     * shows UTC, the clock it was stepped on, until it is changed here.
     */
    {
      field: {
        timezone: true,
      },
      title: "Timezone",
      description: TEMPLATE_TIMEZONE_DESCRIPTION,
      stepId: "recurring",
      fieldType: FormFieldSchemaType.Dropdown,
      dropdownOptions: TimezoneUtil.getTimezoneDropdownOptions(),
      defaultValue: OneUptimeDate.getCurrentTimezone(),
      showIf: isRecurring,
      required: isRecurring,
      placeholder: "Select Timezone",
    },
    {
      field: {
        firstEventScheduledAt: true,
      },
      title: "First Event Scheduled At",
      description: "When would you like the first event to be scheduled?",
      stepId: "first-event",
      fieldType: FormFieldSchemaType.DateTime,
      showIf: isRecurring,
      required: isRecurring,
      placeholder: "Pick Date and Time",
    },
    {
      field: {
        firstEventStartsAt: true,
      },
      title: "First Event Starts At",
      description: "When does the first event start?",
      stepId: "first-event",
      fieldType: FormFieldSchemaType.DateTime,
      showIf: isRecurring,
      required: isRecurring,
      placeholder: "Pick Date and Time",
    },
    {
      field: {
        firstEventEndsAt: true,
      },
      title: "First Event Ends At",
      description: "When does the first event end?",
      stepId: "first-event",
      showIf: isRecurring,
      fieldType: FormFieldSchemaType.DateTime,
      required: isRecurring,
      placeholder: "Pick Date and Time",
    },
  ]);

  return fields;
};

type GetFormStepsFunction = (data: {
  isViewPage: boolean;
  excludeAffectedResources?: boolean;
}) => Array<FormStep<ScheduledMaintenanceTemplate>>;

/*
 * Template Info, Event, Resources Affected, Recurring, and - once Recurring
 * Event is on - First Event. The view page's Edit has no resources on its
 * second step - they have a card of their own there - so that step is
 * called after what it holds: Status Pages.
 */
export const getFormSteps: GetFormStepsFunction = (data: {
  isViewPage: boolean;
  excludeAffectedResources?: boolean;
}): Array<FormStep<ScheduledMaintenanceTemplate>> => {
  return [
    {
      title: "Template Info",
      id: "template-info",
    },
    {
      title: "Maintenance Details",
      id: "event",
    },
    {
      title: data.excludeAffectedResources
        ? "Status Pages"
        : "Resources Affected",
      id: "resources-affected",
    },
    {
      title: "Recurring",
      id: "recurring",
    },
    {
      title: "First Event",
      id: "first-event",
      showIf: isRecurring,
    },
  ];
};

const ScheduledMaintenanceTemplates: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The Owner chip above the table: a template can be found by the person
   * or the team that owns it - who may change it, and who owns the events made
   * from it - the server answering the chip in the list's own query, and the
   * Owners column shows who that is.
   */
  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<ScheduledMaintenanceTemplate>({
    persistKey: "scheduled-maintenance-templates-table",
    ownerUserModelType: ScheduledMaintenanceTemplateOwnerUser,
    ownerTeamModelType: ScheduledMaintenanceTemplateOwnerTeam,
    resourceIdField: "scheduledMaintenanceTemplateId",
  });

  return (
    <Fragment>
      <ModelTable<ScheduledMaintenanceTemplate>
        modelType={ScheduledMaintenanceTemplate}
        enableJsonImportExport={true}
        id="Scheduled-Maintenance-templates-table"
        userPreferencesKey="scheduled-maintenance-templates-table"
        saveFilterProps={{
          tableId: "scheduled-maintenance-templates-table",
        }}
        name="Settings > Scheduled Maintenance Templates"
        isDeleteable={true}
        isEditable={false}
        isCreateable={true}
        isViewable={true}
        createEditModalWidth={ModalWidth.Large}
        cardProps={{
          title: "Scheduled Maintenance Templates",
          description:
            "Ready-made maintenance events for work you do often, with the title, monitors, status pages and notifications filled in. Use one with Create from Template, or make it recurring to schedule events automatically.",
        }}
        noItemsMessage={"No scheduled maintenance templates yet."}
        topContent={filterBar}
        emptyState={facetEmptyState}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery({
          projectId: ProjectUtil.getCurrentProjectId()!,
        })}
        onFetchSuccess={(data: Array<ScheduledMaintenanceTemplate>) => {
          onResourcesFetched(data);
        }}
        selectMoreFields={{
          // The Recurring Event column reads the switch beside the next time.
          isRecurringEvent: true,
        }}
        showViewIdButton={true}
        formSteps={getFormSteps({
          isViewPage: false,
        })}
        formFields={getTemplateFormFields({
          isViewPage: false,
        })}
        showRefreshButton={true}
        /*
         * The list's own route, never the page's: this list is also a tab of
         * a settings page with a route of its own, where View would build
         * "<that page>/<id>", a URL no route matches, and open a blank page.
         */
        viewPageRoute={RouteUtil.populateRouteParams(
          RouteMap[
            PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES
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
          {
            field: {
              scheduleNextEventAt: true,
            },
            title: "Recurring Event",
            type: FieldType.Element,
            /*
             * A next event only for a template that recurs: one turned off
             * creates no more events, whatever time it still holds.
             */
            getElement: (item: ScheduledMaintenanceTemplate) => {
              const nextEventAt: Date | null = getTemplateNextEventAt(item);
              const isLate: boolean = isTemplateEventLate(item);

              return !nextEventAt ? (
                <span data-testid="template-recurring-event">
                  {translator.translateText("No")}
                </span>
              ) : (
                <span
                  data-testid="template-recurring-event"
                  className={isLate ? "text-amber-700" : ""}
                >
                  {translator.translateTemplate(
                    isLate
                      ? LATE_TEMPLATE_EVENT
                      : "Next event will be scheduled at {{date}}",
                    {
                      date: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                        nextEventAt,
                      ),
                    },
                  )}
                </span>
              );
            },
          },
          {
            field: {
              _id: true,
            },
            title: "Owners",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: ScheduledMaintenanceTemplate): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
      />
    </Fragment>
  );
};

export default ScheduledMaintenanceTemplates;
