import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import ModelForm, { FormType } from "Common/UI/Components/Forms/ModelForm";
import Navigation from "Common/UI/Utils/Navigation";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Card from "Common/UI/Components/Card/Card";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import MonitorLinkedResourcesPrefill, {
  MonitorLinkedResourcesPrefillState,
  useMonitorLinkedResourcesPrefillState,
} from "../../Components/AffectedResources/MonitorLinkedResourcesPrefill";
import { SCHEDULED_MAINTENANCE_PREFILL_PAYLOAD_KEYS } from "../../Components/AffectedResources/MonitorLinkedResourcesPrefillRules";
import AffectedResourcesPicker, {
  AffectedResourceType,
  isAffectedResourcesPayload,
} from "../../Components/AffectedResources/AffectedResourcesPicker";
import Label from "Common/Models/DatabaseModels/Label";
import ArchivedValuePicker from "Common/UI/Utils/ArchivedValuePicker";
import getLabelsFormField from "../../Utils/Form/LabelsFormField";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ScheduledMaintenanceTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplate";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ScheduledMaintenanceTemplateOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerTeam";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ScheduledMaintenanceTemplateOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerUser";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import API from "Common/UI/Utils/API/API";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FieldFooterProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import RecurringArrayFieldElement from "Common/UI/Components/Events/RecurringArrayFieldElement";
import Recurring from "Common/Types/Events/Recurring";
import FetchMonitorStatuses from "../../Components/MonitorStatus/FetchMonitorStatuses";
import { getMaintenanceStatusPagesFormField } from "../../Components/ScheduledMaintenance/MaintenanceStatusPagesFormField";
import FetchLabels from "../../Components/Label/FetchLabels";
import RecurringArrayViewElement from "Common/UI/Components/Events/RecurringArrayViewElement";
import getOwnersFormField from "Common/UI/Components/PeoplePicker/OwnersFormField";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  getDefaultMaintenanceEndsAt,
  getDefaultMaintenanceStartsAt,
  getMaintenanceEndsAtError,
  moveMaintenanceEndWithStart,
} from "../../Components/ScheduledMaintenance/ScheduledMaintenanceForm";
import {
  MaintenanceNotifyOptionsReason,
  MaintenanceRemindersReason,
  getEventSubscriberNotificationsSection,
} from "../../Components/ScheduledMaintenance/ScheduledMaintenanceReachLines";
import { MaintenanceReachRecord } from "../../Components/ScheduledMaintenance/ScheduledMaintenanceReach";
import {
  hasPickedMonitors,
  omitMonitorStatusWithoutMonitors,
} from "../../Components/Incident/ChangeMonitorStatusField";
import {
  PUBLISH_CHOICE,
  PublishChoice,
  SCHEDULED_NOTIFICATION_DESCRIPTION,
} from "../../Components/ScheduledMaintenance/ScheduledMaintenancePublishing";
import getPublishAtFormField from "../../Components/ScheduledMaintenance/ScheduledMaintenancePublishingFormFields";
import { getDataStoresMaintenanceField } from "../../Components/ScheduledMaintenance/ScheduledMaintenanceAffectedResourcesFormFields";
import { getColumnChoiceField } from "../../Utils/Form/ColumnChoiceField";
import {
  CreatedRecordKind,
  pickRecordToCreateFrom,
} from "../../Components/CreateFromRecord/CreateFromRecord";
import useRecordToCreateFrom, {
  RecordToCreateFromState,
} from "../../Components/CreateFromRecord/useRecordToCreateFrom";

/*
 * Two steps - Event and Resources Affected - and the review step (see
 * Components/ScheduledMaintenance/ScheduledMaintenanceForm for why). Built
 * once: BasicForm folds the fields next to each other that carry the same
 * section.
 */
const advancedSection: FormFieldCollapsibleSection<ScheduledMaintenance> =
  getAdvancedFormSection<ScheduledMaintenance>();

/*
 * Subscriber Notifications, as an event asks it: first when the event is
 * published on its status pages - right away, unless a time is picked -
 * then who is told, and when. Its line says what is true for the status
 * pages picked and the event's own settings (#9920).
 */
const eventSubscriberNotificationsSection: FormFieldCollapsibleSection<ScheduledMaintenance> =
  getEventSubscriberNotificationsSection<ScheduledMaintenance>();

/*
 * The "Resources Affected" step asks for the event's monitors in a picker of
 * their own, with "Change Monitor Status to" right under them, and for
 * everything else it affects in a second picker - the shape of Declare
 * Incident. The maintainer, on the incident form: "we also need to have
 * monitors and other affected resources as seperate things (so change
 * monitor sttate to makes more sense), only show that dropdown if any
 * monitor is selected." The status acts on the monitors alone: they change
 * to it while the event is ongoing.
 *
 * Together the two pickers offer what the event's own Edit offers, split the
 * same way (Components/ScheduledMaintenance/
 * ScheduledMaintenanceAffectedResourcesFormFields), so an event created from
 * a Proxmox cluster's, a vCenter's, an XCP-ng pool's, a Ceph or Docker Swarm
 * cluster's, a storage array's, an IoT fleet's or a network site's Scheduled
 * Maintenance tab keeps it picked (Components/CreateFromRecord). Each editor
 * and its review step's read-only picker take the same list, so the summary
 * names every type the editor lets the user pick.
 */
const MONITOR_RESOURCE_TYPES: Array<AffectedResourceType> = ["Monitor"];

const OTHER_AFFECTED_RESOURCE_TYPES: Array<AffectedResourceType> = [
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
];

// Change Monitor Status to is asked only once the event has a monitor.
const hasMonitors: (values: FormValues<ScheduledMaintenance>) => boolean = (
  values: FormValues<ScheduledMaintenance>,
): boolean => {
  return hasPickedMonitors(values);
};

const ScheduledMaintenanceCreate: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  // What the picked monitors' linked resources added (survives step changes).
  const linkedResourcesPrefill: MutableRefObject<MonitorLinkedResourcesPrefillState> =
    useMonitorLinkedResourcesPrefillState();

  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const [
    initialValuesForScheduledMaintenance,
    setInitialValuesForScheduledMaintenance,
  ] = useState<JSONObject>({});

  /*
   * The host, cluster, site or other resource whose Scheduled Maintenance
   * tab the page was opened from (?hostId=, ?networkSiteId=, ...): picked on
   * Resources Affected, ahead of a template's resources, and the breadcrumbs
   * go back through its tab. Opened from the project's list, there is none.
   */
  const recordToCreateFrom: RecordToCreateFromState = useRecordToCreateFrom(
    CreatedRecordKind.ScheduledMaintenance,
  );

  // One identity per load: the form latches its initial values once.
  const formInitialValues: JSONObject = useMemo(() => {
    return pickRecordToCreateFrom({
      values: initialValuesForScheduledMaintenance,
      record: recordToCreateFrom.record,
      created: CreatedRecordKind.ScheduledMaintenance,
    });
  }, [initialValuesForScheduledMaintenance, recordToCreateFrom.record]);

  const isPageLoading: boolean = isLoading || recordToCreateFrom.isLoading;

  useEffect(() => {
    if (Navigation.getQueryStringByName("scheduledMaintenanceTemplateId")) {
      fetchScheduledMaintenanceTemplate(
        new ObjectID(
          Navigation.getQueryStringByName("scheduledMaintenanceTemplateId") ||
            "",
        ),
      );
    } else {
      setIsLoading(false);
    }
  }, []);

  const fetchScheduledMaintenanceTemplate: (
    id: ObjectID,
  ) => Promise<void> = async (id: ObjectID): Promise<void> => {
    setError("");
    setIsLoading(true);

    try {
      //fetch scheduledMaintenance template

      const scheduledMaintenanceTemplate: ScheduledMaintenanceTemplate | null =
        await ModelAPI.getItem<ScheduledMaintenanceTemplate>({
          modelType: ScheduledMaintenanceTemplate,
          id: id,
          select: {
            title: true,
            description: true,
            /*
             * Pull `name` alongside `_id` for every affected-resource
             * relation. `relation: true` on the server collapses to
             * `{ _id: true }` for security, which leaves the picker with
             * IDs only and forces its "Unnamed Monitor" fallback.
             */
            monitors: { _id: true, name: true },
            hosts: { _id: true, name: true },
            kubernetesClusters: { _id: true, name: true },
            dockerHosts: { _id: true, name: true },
            podmanHosts: { _id: true, name: true },
            proxmoxClusters: { _id: true, name: true },
            openStackClouds: { _id: true, name: true },
            vmwareVCenters: { _id: true, name: true },
            xcpNgPools: { _id: true, name: true },
            cephClusters: { _id: true, name: true },
            storageArrays: { _id: true, name: true },
            dockerSwarmClusters: { _id: true, name: true },
            iotFleets: { _id: true, name: true },
            databaseServers: { _id: true, name: true },
            cloudResources: { _id: true, name: true },
            networkSites: { _id: true, name: true },
            services: { _id: true, name: true },
            statusPages: true,
            /*
             * Whether the label and the monitor status the template names
             * are archived: an archived one is not prefilled - nobody can
             * pick it for a new event, and the server would refuse it.
             */
            labels: { _id: true, isArchived: true },
            changeMonitorStatusTo: { _id: true, isArchived: true },
            changeMonitorStatusToId: true,
            shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
            shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded: true,
            shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
              true,
            sendSubscriberNotificationsOnBeforeTheEvent: true,
          },
        });

      const teamsListResult: ListResult<ScheduledMaintenanceTemplateOwnerTeam> =
        await ModelAPI.getList<ScheduledMaintenanceTemplateOwnerTeam>({
          modelType: ScheduledMaintenanceTemplateOwnerTeam,
          query: {
            scheduledMaintenanceTemplate: id,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            teamId: true,
          },
          sort: {},
        });

      const usersListResult: ListResult<ScheduledMaintenanceTemplateOwnerUser> =
        await ModelAPI.getList<ScheduledMaintenanceTemplateOwnerUser>({
          modelType: ScheduledMaintenanceTemplateOwnerUser,
          query: {
            scheduledMaintenanceTemplate: id,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            userId: true,
          },
          sort: {},
        });

      if (scheduledMaintenanceTemplate) {
        const initialValue: JSONObject = {
          ...BaseModel.toJSONObject(
            scheduledMaintenanceTemplate,
            ScheduledMaintenanceTemplate,
          ),
          /*
           * Keep `{_id, name}` shape (not bare ID strings) so the picker can
           * render the resource's real name on first paint and seed its
           * name cache for subsequent picker writes.
           */
          monitors: scheduledMaintenanceTemplate.monitors?.map(
            (monitor: Monitor) => {
              return {
                _id: monitor.id!.toString(),
                name: monitor.name || "",
              };
            },
          ),
          hosts: scheduledMaintenanceTemplate.hosts?.map((host: Host) => {
            return {
              _id: host.id!.toString(),
              name: host.name || "",
            };
          }),
          kubernetesClusters:
            scheduledMaintenanceTemplate.kubernetesClusters?.map(
              (cluster: KubernetesCluster) => {
                return {
                  _id: cluster.id!.toString(),
                  name: cluster.name || "",
                };
              },
            ),
          dockerHosts: scheduledMaintenanceTemplate.dockerHosts?.map(
            (dockerHost: DockerHost) => {
              return {
                _id: dockerHost.id!.toString(),
                name: dockerHost.name || "",
              };
            },
          ),
          podmanHosts: scheduledMaintenanceTemplate.podmanHosts?.map(
            (podmanHost: PodmanHost) => {
              return {
                _id: podmanHost.id!.toString(),
                name: podmanHost.name || "",
              };
            },
          ),
          proxmoxClusters: scheduledMaintenanceTemplate.proxmoxClusters?.map(
            (cluster: ProxmoxCluster) => {
              return {
                _id: cluster.id!.toString(),
                name: cluster.name || "",
              };
            },
          ),
          openStackClouds: scheduledMaintenanceTemplate.openStackClouds?.map(
            (cloud: OpenStackCloud) => {
              return {
                _id: cloud.id!.toString(),
                name: cloud.name || "",
              };
            },
          ),
          vmwareVCenters: scheduledMaintenanceTemplate.vmwareVCenters?.map(
            (vcenter: VMwareVCenter) => {
              return {
                _id: vcenter.id!.toString(),
                name: vcenter.name || "",
              };
            },
          ),
          xcpNgPools: scheduledMaintenanceTemplate.xcpNgPools?.map(
            (pool: XcpNgPool) => {
              return {
                _id: pool.id!.toString(),
                name: pool.name || "",
              };
            },
          ),
          cephClusters: scheduledMaintenanceTemplate.cephClusters?.map(
            (cluster: CephCluster) => {
              return {
                _id: cluster.id!.toString(),
                name: cluster.name || "",
              };
            },
          ),
          storageArrays: scheduledMaintenanceTemplate.storageArrays?.map(
            (storageArray: StorageArray) => {
              return {
                _id: storageArray.id!.toString(),
                name: storageArray.name || "",
              };
            },
          ),
          dockerSwarmClusters:
            scheduledMaintenanceTemplate.dockerSwarmClusters?.map(
              (cluster: DockerSwarmCluster) => {
                return {
                  _id: cluster.id!.toString(),
                  name: cluster.name || "",
                };
              },
            ),
          iotFleets: scheduledMaintenanceTemplate.iotFleets?.map(
            (fleet: IoTFleet) => {
              return {
                _id: fleet.id!.toString(),
                name: fleet.name || "",
              };
            },
          ),
          databaseServers: scheduledMaintenanceTemplate.databaseServers?.map(
            (databaseServer: DatabaseServer) => {
              return {
                _id: databaseServer.id!.toString(),
                name: databaseServer.name || "",
              };
            },
          ),
          cloudResources: scheduledMaintenanceTemplate.cloudResources?.map(
            (cloudResource: CloudResource) => {
              return {
                _id: cloudResource.id!.toString(),
                name: cloudResource.name || "",
              };
            },
          ),
          networkSites: scheduledMaintenanceTemplate.networkSites?.map(
            (networkSite: NetworkSite) => {
              return {
                _id: networkSite.id!.toString(),
                name: networkSite.name || "",
              };
            },
          ),
          services: scheduledMaintenanceTemplate.services?.map(
            (service: Service) => {
              return {
                _id: service.id!.toString(),
                name: service.name || "",
              };
            },
          ),
          statusPages: scheduledMaintenanceTemplate.statusPages?.map(
            (statusPage: StatusPage) => {
              return statusPage.id!.toString();
            },
          ),
          labels: ArchivedValuePicker.getLiveValues(
            scheduledMaintenanceTemplate.labels || [],
          ).map((label: Label) => {
            return label.id!.toString();
          }),
          changeMonitorStatusTo: ArchivedValuePicker.isArchived(
            scheduledMaintenanceTemplate.changeMonitorStatusTo,
          )
            ? undefined
            : scheduledMaintenanceTemplate.changeMonitorStatusToId?.toString(),
          ownerUsers: usersListResult.data.map(
            (user: ScheduledMaintenanceTemplateOwnerUser): string => {
              return user.userId!.toString() || "";
            },
          ),
          ownerTeams: teamsListResult.data.map(
            (team: ScheduledMaintenanceTemplateOwnerTeam): string => {
              return team.teamId!.toString() || "";
            },
          ),
        };

        setInitialValuesForScheduledMaintenance(initialValue);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  return (
    <Fragment>
      <Card
        title="Create New Scheduled Maintenance"
        description={
          "Plan maintenance ahead, and tell your team and your status page subscribers when it happens."
        }
        className="mb-10"
      >
        <div>
          {isPageLoading && <DetailListSkeleton fields={4} columns={1} />}
          {error && <ErrorMessage message={error} />}
          {!isPageLoading && !error && (
            <ModelForm<ScheduledMaintenance>
              modelType={ScheduledMaintenance}
              initialValues={formInitialValues}
              name="Create New Scheduled Maintenance Event"
              id="create-scheduledMaintenance-form"
              /*
               * Change Monitor Status to is asked only once a monitor is
               * picked. Without one, a status the form still holds - a
               * template's, or one picked before the last monitor was
               * removed - is not sent: there is no monitor for it to change,
               * and an event's status cannot be changed once it is created.
               */
              onBeforeCreate={async (
                item: ScheduledMaintenance,
                _miscDataProps: JSONObject,
                formValues: JSONObject,
              ): Promise<ScheduledMaintenance> => {
                return omitMonitorStatusWithoutMonitors({
                  item: item,
                  formValues: formValues,
                });
              }}
              steps={[
                {
                  title: "Maintenance Details",
                  id: "event",
                },
                {
                  title: "Resources Affected",
                  id: "resources-affected",
                },
              ]}
              fields={[
                {
                  field: {
                    title: true,
                  },
                  title: "Title",
                  stepId: "event",
                  fieldType: FormFieldSchemaType.Text,
                  required: true,
                  placeholder: "Event Title",
                  // Its column's description only says the title again.
                  hideColumnDescription: true,
                  validation: {
                    minLength: 2,
                  },
                },
                {
                  field: {
                    description: true,
                  },
                  title: "Description",
                  stepId: "event",
                  fieldType: FormFieldSchemaType.Markdown,
                  required: false,
                  description: "Describe the maintenance event here.",
                },
                /*
                 * The next full hour, for an hour: change them only when
                 * they are wrong. Moving the start moves the end with it.
                 */
                {
                  field: {
                    startsAt: true,
                  },
                  title: "Starts At",
                  stepId: "event",
                  fieldType: FormFieldSchemaType.DateTime,
                  required: true,
                  placeholder: "Pick Date and Time",
                  /*
                   * Or the day the Calendar view's + was pressed on
                   * (?startsAt=, ScheduledMaintenanceCalendar).
                   */
                  getDefaultValue: (): string => {
                    return getDefaultMaintenanceStartsAt(
                      Navigation.getQueryStringByName("startsAt"),
                    );
                  },
                  onChange: moveMaintenanceEndWithStart,
                },
                {
                  field: {
                    endsAt: true,
                  },
                  title: "Ends At",
                  stepId: "event",
                  fieldType: FormFieldSchemaType.DateTime,
                  required: true,
                  placeholder: "Pick Date and Time",
                  getDefaultValue: (
                    values: FormValues<ScheduledMaintenance>,
                  ): string => {
                    return getDefaultMaintenanceEndsAt(values);
                  },
                  customValidation: (
                    values: FormValues<ScheduledMaintenance>,
                  ): string | null => {
                    return getMaintenanceEndsAtError(values);
                  },
                },
                /*
                 * Owners and labels, folded under Advanced at the end of the
                 * step, as Declare Incident folds its labels: owner and label
                 * rules cover most events. People and teams in one picker,
                 * kept in ownerUsers / ownerTeams: ScheduledMaintenanceService
                 * adds them as the event's owners. The summary step lists
                 * them by name.
                 */
                getOwnersFormField({
                  stepId: "event",
                  description:
                    "Who owns this event. They receive updates they turned on in Notification Settings.",
                  collapsibleSection: advancedSection,
                }),
                getLabelsFormField<ScheduledMaintenance>({
                  stepId: "event",
                  collapsibleSection: advancedSection,
                  getSummaryElement: (
                    item: FormValues<ScheduledMaintenance>,
                  ) => {
                    if (!item.labels || !Array.isArray(item.labels)) {
                      return (
                        <p>{translator.translateText("No labels assigned.")}</p>
                      );
                    }

                    const labelIds: Array<ObjectID> = [];

                    for (const label of item.labels) {
                      if (typeof label === "string") {
                        labelIds.push(new ObjectID(label));
                        continue;
                      }

                      if (label instanceof ObjectID) {
                        labelIds.push(label);
                        continue;
                      }

                      if (label instanceof Label) {
                        labelIds.push(
                          new ObjectID(label._id?.toString() || ""),
                        );
                        continue;
                      }
                    }

                    return (
                      <div>
                        <FetchLabels labelIds={labelIds} />
                      </div>
                    );
                  },
                }),
                /*
                 * Whose data alerts stay quiet: few events name one, so it folds with what else
                 * most people leave alone, and the resources step stays at what they do set.
                 */
                {
                  ...getDataStoresMaintenanceField(),
                  field: { dataStoreIds: true },
                  stepId: "event",
                  collapsibleSection: advancedSection,
                },
                /*
                 * The event's monitors, on their own: Change Monitor Status
                 * to right below acts on them, and the status pages that show
                 * them are suggested under the status page picker.
                 */
                {
                  field: {
                    monitors: true,
                  },
                  title: "Monitors",
                  stepId: "resources-affected",
                  description:
                    "Search and attach the monitors affected by this scheduled maintenance.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  required: false,
                  getCustomElement: (
                    values: FormValues<ScheduledMaintenance>,
                    elementProps: CustomElementProps,
                  ) => {
                    return (
                      <AffectedResourcesPicker
                        monitors={values.monitors as Array<Monitor>}
                        resourceTypes={MONITOR_RESOURCE_TYPES}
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
                    currentValues: FormValues<ScheduledMaintenance>,
                    setNewFormValues: (
                      values: FormValues<ScheduledMaintenance>,
                    ) => void,
                  ) => {
                    /*
                     * FormField's CustomComponent path calls our onChange
                     * first and then setFieldValue(fieldName, value), which
                     * puts the picker's whole payload in `monitors`. Defer
                     * the split via microtask so it runs after that lands and
                     * our write wins. Only the monitors are this picker's to
                     * write.
                     */
                    if (isAffectedResourcesPayload(value)) {
                      const payload: typeof value = value;
                      queueMicrotask(() => {
                        setNewFormValues({
                          ...currentValues,
                          monitors: payload.monitors,
                        } as FormValues<ScheduledMaintenance>);
                      });
                    }
                  },
                  /*
                   * Bare IDs once the picker has written to the form, or
                   * {_id, name} objects from a template the user has not
                   * touched: the read-only picker names both, looking up any
                   * name it lacks.
                   */
                  getSummaryElement: (
                    item: FormValues<ScheduledMaintenance>,
                  ) => {
                    if (!hasMonitors(item)) {
                      return (
                        <p>
                          {translator.translateText(
                            "No monitors affected by this maintenance event.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <AffectedResourcesPicker
                        readOnly={true}
                        monitors={item.monitors as Array<Monitor>}
                        resourceTypes={MONITOR_RESOURCE_TYPES}
                        onChange={() => {
                          // Read-only: nothing to change.
                        }}
                      />
                    );
                  },
                },
                /*
                 * Right under the monitors it acts on, and only once one is
                 * picked: without a monitor there is nothing for it to
                 * change. The monitors change to it when the event starts,
                 * and back to operational when it ends. Hidden, it keeps what
                 * it holds - a template's status, or one picked before the
                 * last monitor was removed - and shows it again with the next
                 * monitor; onBeforeCreate never sends it without one.
                 */
                {
                  field: {
                    changeMonitorStatusTo: true,
                  },
                  title: "Change Monitor Status to",
                  stepId: "resources-affected",
                  description:
                    "When the event starts, its monitors change to this status, and back to operational when it ends.",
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
                  showIf: hasMonitors,
                  getSummaryElement: (
                    item: FormValues<ScheduledMaintenance>,
                  ) => {
                    if (!item.changeMonitorStatusTo) {
                      return (
                        <p>
                          {translator.translateText(
                            "Status of the monitors will not be changed when this maintenance event starts.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <FetchMonitorStatuses
                        monitorStatusIds={[
                          new ObjectID(item.changeMonitorStatusTo.toString()),
                        ]}
                        shouldAnimate={false}
                      />
                    );
                  },
                },
                /*
                 * Everything else the event affects. Anchored on `hosts`; its
                 * payload is split back into each relation by the onChange
                 * below, and the hidden registrations further down load and
                 * send the rest.
                 */
                {
                  field: {
                    hosts: true,
                  },
                  title: "Other Affected Resources",
                  stepId: "resources-affected",
                  description:
                    "Hosts, clusters, databases, cloud resources, network sites and other resources this maintenance affects. A network site covers every site beneath it.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  required: false,
                  getCustomElement: (
                    values: FormValues<ScheduledMaintenance>,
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
                        vmwareVCenters={
                          values.vmwareVCenters as Array<VMwareVCenter>
                        }
                        xcpNgPools={values.xcpNgPools as Array<XcpNgPool>}
                        cephClusters={values.cephClusters as Array<CephCluster>}
                        storageArrays={
                          values.storageArrays as Array<StorageArray>
                        }
                        dockerSwarmClusters={
                          values.dockerSwarmClusters as Array<DockerSwarmCluster>
                        }
                        iotFleets={values.iotFleets as Array<IoTFleet>}
                        databaseServers={
                          values.databaseServers as Array<DatabaseServer>
                        }
                        cloudResources={
                          values.cloudResources as Array<CloudResource>
                        }
                        networkSites={values.networkSites as Array<NetworkSite>}
                        services={values.services as Array<Service>}
                        resourceTypes={OTHER_AFFECTED_RESOURCE_TYPES}
                        ariaLabelledby={elementProps.ariaLabelledby}
                        onChange={(payload: unknown) => {
                          elementProps.onChange?.(payload);
                        }}
                      />
                    );
                  },
                  onChange: (
                    value: unknown,
                    currentValues: FormValues<ScheduledMaintenance>,
                    setNewFormValues: (
                      values: FormValues<ScheduledMaintenance>,
                    ) => void,
                  ) => {
                    /*
                     * Deferred, as the monitors' split is. The monitors are
                     * the other picker's: not written here.
                     */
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
                        } as FormValues<ScheduledMaintenance>);
                      });
                    }
                  },
                  /*
                   * What the picked monitors are linked to, added here
                   * (MonitorLinkedResourcesPrefill).
                   */
                  getFooterElement: (
                    values: FormValues<ScheduledMaintenance>,
                    _error?: string,
                    footer?: FieldFooterProps,
                  ) => {
                    return (
                      <MonitorLinkedResourcesPrefill
                        monitorIds={values.monitors}
                        values={values as Record<string, unknown>}
                        footer={footer}
                        payloadKeys={SCHEDULED_MAINTENANCE_PREFILL_PAYLOAD_KEYS}
                        state={linkedResourcesPrefill}
                      />
                    );
                  },
                  /*
                   * The form holds bare IDs once the picker has written to
                   * it, or {_id, name} objects from a template prefill or the
                   * record the page was opened from. The read-only picker
                   * takes both and looks up any name it lacks, so the review
                   * step names every resource the user picked instead of
                   * counting them.
                   */
                  getSummaryElement: (
                    item: FormValues<ScheduledMaintenance>,
                  ) => {
                    const hasResources: boolean = [
                      item.hosts,
                      item.kubernetesClusters,
                      item.dockerHosts,
                      item.podmanHosts,
                      item.proxmoxClusters,
                      item.openStackClouds,
                      item.vmwareVCenters,
                      item.xcpNgPools,
                      item.cephClusters,
                      item.storageArrays,
                      item.dockerSwarmClusters,
                      item.iotFleets,
                      item.databaseServers,
                      item.cloudResources,
                      item.networkSites,
                      item.services,
                    ].some((resources: unknown): boolean => {
                      return Array.isArray(resources) && resources.length > 0;
                    });
                    if (!hasResources) {
                      return (
                        <p>
                          {translator.translateText(
                            "No other resources affected by this maintenance event.",
                          )}
                        </p>
                      );
                    }
                    return (
                      <AffectedResourcesPicker
                        readOnly={true}
                        hosts={item.hosts as Array<Host>}
                        kubernetesClusters={
                          item.kubernetesClusters as Array<KubernetesCluster>
                        }
                        dockerHosts={item.dockerHosts as Array<DockerHost>}
                        podmanHosts={item.podmanHosts as Array<PodmanHost>}
                        proxmoxClusters={
                          item.proxmoxClusters as Array<ProxmoxCluster>
                        }
                        openStackClouds={
                          item.openStackClouds as Array<OpenStackCloud>
                        }
                        vmwareVCenters={
                          item.vmwareVCenters as Array<VMwareVCenter>
                        }
                        xcpNgPools={item.xcpNgPools as Array<XcpNgPool>}
                        cephClusters={item.cephClusters as Array<CephCluster>}
                        storageArrays={
                          item.storageArrays as Array<StorageArray>
                        }
                        dockerSwarmClusters={
                          item.dockerSwarmClusters as Array<DockerSwarmCluster>
                        }
                        iotFleets={item.iotFleets as Array<IoTFleet>}
                        databaseServers={
                          item.databaseServers as Array<DatabaseServer>
                        }
                        cloudResources={
                          item.cloudResources as Array<CloudResource>
                        }
                        networkSites={item.networkSites as Array<NetworkSite>}
                        services={item.services as Array<Service>}
                        resourceTypes={OTHER_AFFECTED_RESOURCE_TYPES}
                        onChange={() => {
                          // Read-only: nothing to change.
                        }}
                      />
                    );
                  },
                },
                /*
                 * Hidden registrations so ModelForm.getSelectFields includes
                 * kubernetesClusters/dockerHosts/podmanHosts/proxmoxClusters/
                 * vmwareVCenters/xcpNgPools/cephClusters/storageArrays/
                 * dockerSwarmClusters/iotFleets/databaseServers/
                 * cloudResources/networkSites/services on load and submit
                 * (hosts is the second picker's anchor above).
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
                /*
                 * Starts empty, and says so: an event shows only on the
                 * pages picked here, and tells their subscribers. Under it,
                 * the pages that show the affected monitors, one click to
                 * add; the review step warns when none is picked.
                 */
                getMaintenanceStatusPagesFormField<ScheduledMaintenance>({
                  stepId: "resources-affected",
                }),
                /*
                 * Folded to one line that says what happens. The event is
                 * published right away - for one planned long before
                 * customers should hear of it, a time picked here keeps it
                 * off the pages, and its subscribers told nothing, until
                 * then. All three switches are on, as on the model:
                 * subscribers hear when the event is scheduled, starts and
                 * ends - as far as the status pages picked show maintenance
                 * events and notify, which the line says (#9920).
                 */
                getColumnChoiceField<ScheduledMaintenance, PublishChoice>({
                  config: PUBLISH_CHOICE,
                  column: "publishOnStatusPageAt",
                  stepId: "resources-affected",
                  collapsibleSection: eventSubscriberNotificationsSection,
                }),
                getPublishAtFormField({
                  stepId: "resources-affected",
                  collapsibleSection: eventSubscriberNotificationsSection,
                }),
                /*
                 * Under the question of when the event is published: the
                 * 'scheduled' notification goes out then, so the box says
                 * so. The start and end boxes say what they are in their
                 * names; their columns' own help (in English, "this event
                 * event is changed to ongoing?") only repeated them.
                 */
                {
                  field: {
                    shouldStatusPageSubscribersBeNotifiedOnEventCreated: true,
                  },
                  title: "When the event is scheduled",
                  description: SCHEDULED_NOTIFICATION_DESCRIPTION,
                  stepId: "resources-affected",
                  collapsibleSection: eventSubscriberNotificationsSection,
                  fieldType: FormFieldSchemaType.Checkbox,
                  defaultValue: true,
                  required: false,
                },
                {
                  field: {
                    shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing:
                      true,
                  },
                  title: "When the event starts",
                  hideColumnDescription: true,
                  stepId: "resources-affected",
                  collapsibleSection: eventSubscriberNotificationsSection,
                  fieldType: FormFieldSchemaType.Checkbox,
                  defaultValue: true,
                  required: false,
                },
                {
                  field: {
                    shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded:
                      true,
                  },
                  title: "When the event ends",
                  hideColumnDescription: true,
                  stepId: "resources-affected",
                  collapsibleSection: eventSubscriberNotificationsSection,
                  fieldType: FormFieldSchemaType.Checkbox,
                  defaultValue: true,
                  required: false,
                  /*
                   * Under the three moments: why nobody would be told of
                   * any of them - no status page picked, the pages picked
                   * hide maintenance events or send nothing (#9920).
                   */
                  getFooterElement: (
                    values: FormValues<ScheduledMaintenance>,
                  ) => {
                    return (
                      <MaintenanceNotifyOptionsReason
                        values={values}
                        record={MaintenanceReachRecord.Event}
                      />
                    );
                  },
                },
                {
                  field: {
                    sendSubscriberNotificationsOnBeforeTheEvent: true,
                  },
                  stepId: "resources-affected",
                  collapsibleSection: eventSubscriberNotificationsSection,
                  title: "Reminders before the event",
                  description:
                    "Remind subscribers before the event starts, for example 1 day before.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  getCustomElement: (
                    value: FormValues<ScheduledMaintenance>,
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
                  /*
                   * Which reminders are not sent: due before the event is
                   * published, or whose time has passed (#9920).
                   */
                  getFooterElement: (
                    values: FormValues<ScheduledMaintenance>,
                  ) => {
                    return <MaintenanceRemindersReason values={values} />;
                  },
                  getSummaryElement: (
                    item: FormValues<ScheduledMaintenance>,
                  ) => {
                    if (
                      !item.sendSubscriberNotificationsOnBeforeTheEvent ||
                      (Array.isArray(
                        item.sendSubscriberNotificationsOnBeforeTheEvent,
                      ) &&
                        item.sendSubscriberNotificationsOnBeforeTheEvent
                          .length === 0)
                    ) {
                      return (
                        <p>
                          {translator.translateText(
                            "No reminders set for subscribers.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <RecurringArrayViewElement
                        value={
                          item.sendSubscriberNotificationsOnBeforeTheEvent as Recurring[]
                        }
                        postfix=" before the event begins"
                      />
                    );
                  },
                  required: false,
                },
              ]}
              onSuccess={(createdItem: ScheduledMaintenance) => {
                Navigation.navigate(
                  RouteUtil.populateRouteParams(
                    RouteUtil.populateRouteParams(
                      RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW] as Route,
                      {
                        modelId: createdItem._id,
                      },
                    ),
                  ),
                );
              }}
              submitButtonText={"Create Maintenance Event"}
              formType={FormType.Create}
              summary={{
                enabled: true,
              }}
            />
          )}
        </div>
      </Card>
    </Fragment>
  );
};

export default ScheduledMaintenanceCreate;
