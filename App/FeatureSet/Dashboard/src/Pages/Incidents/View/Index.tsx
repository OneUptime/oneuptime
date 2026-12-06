import AffectedResourcesDisplay from "../../../Components/AffectedResources/AffectedResourcesDisplay";
import ChangeIncidentState from "../../../Components/Incident/ChangeState";
import LabelsElement from "Common/UI/Components/Label/Labels";
import OnCallDutyPoliciesView from "../../../Components/OnCallPolicy/OnCallPolicies";
import SubscriberNotificationStatus from "../../../Components/StatusPageSubscribers/SubscriberNotificationStatus";
import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Black, Red500 } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import PageLoader from "Common/UI/Components/Loader/PageLoader";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import Pill from "Common/UI/Components/Pill/Pill";
import ProbeElement from "Common/UI/Components/Probe/Probe";
import FieldType from "Common/UI/Components/Types/FieldType";
import BaseAPI from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import Label from "Common/Models/DatabaseModels/Label";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import UserElement from "../../../Components/User/User";
import Card from "Common/UI/Components/Card/Card";
import DashboardLogsViewer from "../../../Components/Logs/LogsViewer";
import TelemetryType from "Common/Types/Telemetry/TelemetryType";
import JSONFunctions from "Common/Types/JSONFunctions";
import TraceTable from "../../../Components/Traces/TraceTable";
import { TelemetryQuery } from "Common/Types/Telemetry/TelemetryQuery";
import MetricView from "../../../Components/Metrics/MetricView";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import IconProp from "Common/Types/Icon/IconProp";
import HeaderAlert, {
  HeaderAlertType,
} from "Common/UI/Components/HeaderAlert/HeaderAlert";
import ColorSwatch from "Common/Types/ColorSwatch";
import IncidentFeedElement from "../../../Components/Incident/IncidentFeed";
import EntityRunbooks from "../../../Components/Runbook/EntityRunbooks";
import IncidentAffectedResources from "./AffectedResources";
import IncidentMemberRoleAssignment from "../../../Components/Incident/IncidentMemberRoleAssignment";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Service from "Common/Models/DatabaseModels/Service";
import AffectedResourcesPicker, {
  isAffectedResourcesPayload,
} from "../../../Components/AffectedResources/AffectedResourcesPicker";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import ExceptionInstanceTable from "../../../Components/Exceptions/ExceptionInstanceTable";
import Query from "Common/Types/BaseDatabase/Query";
import Span from "Common/Models/AnalyticsModels/Span";
import Log from "Common/Models/AnalyticsModels/Log";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";

const IncidentView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [incidentStateTimeline, setIncidentStateTimeline] = useState<
    IncidentStateTimeline[]
  >([]);
  const [incidentStates, setIncidentStates] = useState<IncidentState[]>([]);

  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(false);

  const [telemetryQuery, setTelemetryQuery] = useState<TelemetryQuery | null>(
    null,
  );
  const [isPrivate, setIsPrivate] = useState<boolean>(false);
  const [incidentTitle, setIncidentTitle] = useState<string>("");
  const [isUnbanning, setIsUnbanning] = useState<boolean>(false);
  const [unbanResult, setUnbanResult] = useState<string>("");

  const CROWDSEC_WEBHOOKS: Record<string, string> = {
    tools:
      "https://oneuptime.cw2tecnologia.com.br/workflow/trigger/de95af4d-b0d4-4d63-a05b-fc5dec16d07b",
    monitoramento:
      "https://oneuptime.cw2tecnologia.com.br/workflow/trigger/95c052c2-2d1e-4249-80fd-156af4790942",
  };

  type CrowdSecInfo = { server: string; ip: string } | null;

  const parseCrowdSec = (title: string): CrowdSecInfo => {
    const m: RegExpMatchArray | null = title.match(
      /\[CrowdSec\/(\w+)\].*?(\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3})/,
    );
    if (!m) {
      return null;
    }
    return { server: m[1]!, ip: m[2]! };
  };

  const handleUnban: PromiseVoidFunction = async (): Promise<void> => {
    const info: CrowdSecInfo = parseCrowdSec(incidentTitle);
    if (!info) {
      return;
    }
    setIsUnbanning(true);
    setUnbanResult("");
    try {
      const url: string | undefined = CROWDSEC_WEBHOOKS[info.server];
      if (!url) {
        setUnbanResult(`Servidor desconhecido: ${info.server}`);
        return;
      }
      const resp: Response = await fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ ip: info.ip }),
      });
      const data: { status?: string } = (await resp.json()) as {
        status?: string;
      };
      setUnbanResult(
        data.status === "Scheduled"
          ? `IP ${info.ip} desbanido com sucesso`
          : `Resposta: ${JSON.stringify(data)}`,
      );
    } catch (err: unknown) {
      setUnbanResult(`Erro: ${(err as Error).message}`);
    } finally {
      setIsUnbanning(false);
    }
  };

  const fetchData: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setIsLoading(true);

      const incidentTimelines: ListResult<IncidentStateTimeline> =
        await ModelAPI.getList({
          modelType: IncidentStateTimeline,
          query: {
            incidentId: modelId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            startsAt: true,
            createdByUser: {
              name: true,
              email: true,
              profilePictureId: true,
            },
            incidentStateId: true,
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
        });

      const incidentStates: ListResult<IncidentState> = await ModelAPI.getList({
        modelType: IncidentState,
        query: {},
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          name: true,
          isAcknowledgedState: true,
          isResolvedState: true,
        },
        sort: {},
      });

      const incident: Incident | null = await ModelAPI.getItem({
        id: modelId,
        modelType: Incident,
        select: {
          telemetryQuery: true,
          isPrivate: true,
          title: true,
        },
      });

      let telemetryQuery: TelemetryQuery | null = null;

      if (incident?.telemetryQuery) {
        telemetryQuery = JSONFunctions.deserialize(
          incident?.telemetryQuery as any,
        ) as any;
      }

      setIsPrivate(incident?.isPrivate === true);
      setIncidentTitle(incident?.title || "");
      setTelemetryQuery(telemetryQuery);
      setIncidentStates(incidentStates.data as IncidentState[]);
      setIncidentStateTimeline(
        incidentTimelines.data as IncidentStateTimeline[],
      );
      setError("");
    } catch (err) {
      setError(BaseAPI.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  const handleResendNotification: () => Promise<void> =
    async (): Promise<void> => {
      try {
        setIsLoading(true);

        // Reset the notification status to Pending so the worker can pick it up again
        await ModelAPI.updateById({
          id: modelId,
          modelType: Incident,
          data: {
            subscriberNotificationStatusOnIncidentCreated:
              StatusPageSubscriberNotificationStatus.Pending,
            subscriberNotificationStatusMessage:
              "Notification queued for resending",
          },
        });

        // Refresh the data to show updated status
        await fetchData();
      } catch (err) {
        setError(BaseAPI.getFriendlyMessage(err));
      } finally {
        setIsLoading(false);
      }
    };

  useEffect(() => {
    fetchData().catch((err: Error) => {
      setError(BaseAPI.getFriendlyMessage(err));
    });
  }, []);

  if (isLoading) {
    return <PageLoader isVisible={true} />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  type GetIncidentStateFunction = () => IncidentState | undefined;

  const getAcknowledgeState: GetIncidentStateFunction = ():
    | IncidentState
    | undefined => {
    return incidentStates.find((state: IncidentState) => {
      return state.isAcknowledgedState;
    });
  };

  const getResolvedState: GetIncidentStateFunction = ():
    | IncidentState
    | undefined => {
    return incidentStates.find((state: IncidentState) => {
      return state.isResolvedState;
    });
  };

  type getTimeFunction = () => string;

  const getTimeToAcknowledge: getTimeFunction = (): string => {
    const incidentStartTime: Date =
      incidentStateTimeline[0]?.startsAt || new Date();

    const acknowledgeTime: Date | undefined = incidentStateTimeline
      .reverse()
      .find((timeline: IncidentStateTimeline) => {
        return (
          timeline.incidentStateId?.toString() ===
          getAcknowledgeState()?._id?.toString()
        );
      })?.startsAt;

    const resolveTime: Date | undefined = incidentStateTimeline
      .reverse()
      .find((timeline: IncidentStateTimeline) => {
        return (
          timeline.incidentStateId?.toString() ===
          getResolvedState()?._id?.toString()
        );
      })?.startsAt;

    if (!acknowledgeTime && !resolveTime) {
      return (
        "Not yet " +
        (getAcknowledgeState()?.name?.toLowerCase() || "acknowledged")
      );
    }

    if (!acknowledgeTime && resolveTime) {
      return OneUptimeDate.convertMinutesToDaysHoursAndMinutes(
        OneUptimeDate.getDifferenceInMinutes(resolveTime, incidentStartTime),
      );
    }

    return OneUptimeDate.convertMinutesToDaysHoursAndMinutes(
      OneUptimeDate.getDifferenceInMinutes(acknowledgeTime!, incidentStartTime),
    );
  };

  const getTimeToResolve: getTimeFunction = (): string => {
    const incidentStartTime: Date =
      incidentStateTimeline[0]?.startsAt || new Date();

    const resolveTime: Date | undefined = incidentStateTimeline.find(
      (timeline: IncidentStateTimeline) => {
        return (
          timeline.incidentStateId?.toString() ===
          getResolvedState()?._id?.toString()
        );
      },
    )?.startsAt;

    if (!resolveTime) {
      return (
        "Not yet " + (getResolvedState()?.name?.toLowerCase() || "resolved")
      );
    }

    return OneUptimeDate.convertMinutesToDaysHoursAndMinutes(
      OneUptimeDate.getDifferenceInMinutes(resolveTime, incidentStartTime),
    );
  };

  type GetInfoCardFunction = (value: string) => ReactElement;

  const getInfoCardValue: GetInfoCardFunction = (
    value: string,
  ): ReactElement => {
    return <div className="font-medium text-gray-900 text-lg">{value}</div>;
  };

  return (
    <Fragment>
      {isPrivate && (
        <div className="mb-4 flex items-start gap-3 rounded-lg border border-red-200 bg-red-50 px-4 py-3">
          <Icon
            icon={IconProp.Lock}
            className="w-5 h-5 mt-0.5 text-red-600 shrink-0"
          />
          <div>
            <div className="text-sm font-semibold text-red-800">
              Private Incident
            </div>
            <div className="text-sm text-red-700">
              Visible only to this incident&apos;s owner users, members of its
              owner teams, project admins, and project owners. This incident is
              hidden from all status pages and from other project members.
            </div>
          </div>
        </div>
      )}

      {/* CrowdSec Unban Banner */}
      {parseCrowdSec(incidentTitle) && (
        <div className="mb-4 flex items-center gap-3 rounded-lg border border-orange-200 bg-orange-50 px-4 py-3">
          <div className="flex-1">
            <div className="text-sm font-semibold text-orange-800">
              🛡️ CrowdSec — IP bloqueado:{" "}
              <span className="font-mono">
                {parseCrowdSec(incidentTitle)?.ip}
              </span>{" "}
              (servidor: {parseCrowdSec(incidentTitle)?.server})
            </div>
            {unbanResult && (
              <div className="text-sm mt-1 text-orange-700">{unbanResult}</div>
            )}
          </div>
          <button
            onClick={(): void => {
              handleUnban().catch((err: Error) => {
                setUnbanResult(`Erro: ${err.message}`);
              });
            }}
            disabled={isUnbanning}
            className="shrink-0 px-4 py-2 rounded-md bg-orange-600 text-white text-sm font-medium hover:bg-orange-700 disabled:opacity-50 transition-colors"
          >
            {isUnbanning ? "Desbanindo..." : "Desbanir IP"}
          </button>
        </div>
      )}

      {/* Incident View  */}
      <CardModelDetail<Incident>
        name="Incident Details"
        cardProps={{
          title: "Incident Details",
          description: "Here are more details for this incident.",
        }}
        isEditable={true}
        formSteps={[
          {
            title: "Incident Details",
            id: "incident-details",
          },
          {
            title: "Labels",
            id: "labels",
          },
        ]}
        formFields={[
          {
            field: {
              title: true,
            },
            title: "Incident Title",
            stepId: "incident-details",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Incident Title",
            validation: {
              minLength: 2,
            },
          },

          {
            field: {
              incidentSeverity: true,
            },
            title: "Incident Severity",
            description: "What type of incident is this?",
            fieldType: FormFieldSchemaType.Dropdown,
            stepId: "incident-details",
            dropdownModal: {
              type: IncidentSeverity,
              labelField: "name",
              valueField: "_id",
            },
            required: true,
            placeholder: "Incident Severity",
          },
          {
            field: {
              labels: true,
            },
            title: "Labels ",
            stepId: "labels",
            description:
              "Team members with access to these labels will only be able to access this resource. This is optional and an advanced feature.",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: Label,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Labels",
          },
        ]}
        modelDetailProps={{
          selectMoreFields: {
            incidentNumberWithPrefix: true,
            createdByUser: {
              _id: true,
              name: true,
              email: true,
              profilePictureId: true,
            },
            subscriberNotificationStatusMessage: true,
          },
          onBeforeFetch: async (): Promise<JSONObject> => {
            // get ack incident.

            const incidentTimelines: ListResult<IncidentStateTimeline> =
              await ModelAPI.getList({
                modelType: IncidentStateTimeline,
                query: {
                  incidentId: modelId,
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
                select: {
                  _id: true,

                  createdAt: true,
                  createdByUser: {
                    name: true,
                    email: true,
                    profilePictureId: true,
                  },
                  incidentState: {
                    name: true,
                    isResolvedState: true,
                    isAcknowledgedState: true,
                  },
                },
                sort: {},
              });

            return incidentTimelines;
          },
          showDetailsInNumberOfColumns: 2,
          modelType: Incident,
          id: "model-detail-incidents",
          fields: [
            {
              field: {
                incidentNumber: true,
                incidentNumberWithPrefix: true,
              },
              title: "Incident Number",
              fieldType: FieldType.Element,
              getElement: (item: Incident): ReactElement => {
                if (!item.incidentNumber) {
                  return <>-</>;
                }

                return (
                  <div className="inline-flex items-center gap-2 px-3 py-2 rounded-lg bg-gray-50 border border-gray-200">
                    <div className="flex items-center justify-center w-6 h-6 rounded-md bg-gray-100">
                      <svg
                        className="w-3.5 h-3.5 text-gray-500"
                        fill="none"
                        viewBox="0 0 24 24"
                        stroke="currentColor"
                        strokeWidth={2}
                      >
                        <path
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          d="M12 9v2m0 4h.01m-6.938 4h13.856c1.54 0 2.502-1.667 1.732-3L13.732 4c-.77-1.333-2.694-1.333-3.464 0L3.34 16c-.77 1.333.192 3 1.732 3z"
                        />
                      </svg>
                    </div>
                    <span className="text-lg font-semibold text-gray-700">
                      {item.incidentNumberWithPrefix ||
                        `#${item.incidentNumber}`}
                    </span>
                  </div>
                );
              },
            },
            {
              field: {
                _id: true,
              },
              title: "Incident ID",
              fieldType: FieldType.ObjectID,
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
                currentIncidentState: {
                  color: true,
                  name: true,
                },
              },
              title: "Current State",
              fieldType: FieldType.Entity,
              getElement: (item: Incident): ReactElement => {
                if (!item["currentIncidentState"]) {
                  throw new BadDataException("Incident Status not found");
                }

                return (
                  <Pill
                    color={item.currentIncidentState.color || Black}
                    text={item.currentIncidentState.name || "Unknown"}
                  />
                );
              },
            },
            {
              field: {
                incidentSeverity: {
                  color: true,
                  name: true,
                },
              },
              title: "Incident Severity",
              fieldType: FieldType.Entity,
              getElement: (item: Incident): ReactElement => {
                if (!item["incidentSeverity"]) {
                  throw new BadDataException("Incident Severity not found");
                }

                return (
                  <Pill
                    color={item.incidentSeverity.color || Black}
                    text={item.incidentSeverity.name || "Unknown"}
                  />
                );
              },
            },
            {
              field: {
                isPrivate: true,
              },
              title: "Visibility",
              fieldType: FieldType.Element,
              showIf: (item: Incident): boolean => {
                return item.isPrivate === true;
              },
              getElement: (): ReactElement => {
                return <Pill color={Red500} text="Private" />;
              },
            },
            {
              field: {
                onCallDutyPolicies: {
                  name: true,
                  _id: true,
                },
              },
              title: "On-Call Duty Policies",
              fieldType: FieldType.Element,
              getElement: (item: Incident): ReactElement => {
                return (
                  <OnCallDutyPoliciesView
                    onCallPolicies={item.onCallDutyPolicies || []}
                  />
                );
              },
            },
            {
              field: {
                declaredAt: true,
              },
              title: "Declared At",
              fieldType: FieldType.DateTime,
            },
            {
              field: {
                createdByProbe: {
                  name: true,
                  iconFileId: true,
                },
              },
              title: "Declared By",
              fieldType: FieldType.Element,
              getElement: (item: Incident): ReactElement => {
                if (item.createdByProbe) {
                  return <ProbeElement probe={item.createdByProbe} />;
                }

                if (item.createdByUser) {
                  return <UserElement user={item.createdByUser} />;
                }

                return <p>Unknown</p>;
              },
            },
            {
              field: {
                subscriberNotificationStatusOnIncidentCreated: true,
              },
              title: "Subscriber Notification Status",
              fieldType: FieldType.Element,
              getElement: (item: Incident): ReactElement => {
                return (
                  <SubscriberNotificationStatus
                    status={item.subscriberNotificationStatusOnIncidentCreated}
                    subscriberNotificationStatusMessage={
                      item.subscriberNotificationStatusMessage
                    }
                    onResendNotification={handleResendNotification}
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
              getElement: (item: Incident): ReactElement => {
                return <LabelsElement labels={item["labels"] || []} />;
              },
            },
          ],
          modelId: modelId,
        }}
      />

      <CardModelDetail<Incident>
        name="Affected Resources"
        cardProps={{
          title: "Affected Resources",
          description:
            "Monitors, hosts, Kubernetes clusters, Docker hosts, and services affected by this incident.",
        }}
        isEditable={true}
        formFields={[
          {
            field: {
              monitors: true,
            },
            title: "",
            description:
              "Search and attach monitors, hosts, Kubernetes clusters, Docker hosts, or services affected by this incident.",
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            getCustomElement: (
              values: FormValues<Incident>,
              elementProps: CustomElementProps,
            ) => {
              return (
                <AffectedResourcesPicker
                  monitors={values.monitors as Array<Monitor>}
                  hosts={values.hosts as Array<Host>}
                  kubernetesClusters={
                    values.kubernetesClusters as Array<KubernetesCluster>
                  }
                  dockerHosts={values.dockerHosts as Array<DockerHost>}
                  podmanHosts={values.podmanHosts as Array<PodmanHost>}
                  services={values.services as Array<Service>}
                  onChange={(payload: unknown) => {
                    elementProps.onChange?.(payload);
                  }}
                />
              );
            },
            onChange: (
              value: unknown,
              currentValues: FormValues<Incident>,
              setNewFormValues: (values: FormValues<Incident>) => void,
            ) => {
              if (isAffectedResourcesPayload(value)) {
                const payload: typeof value = value;
                queueMicrotask(() => {
                  setNewFormValues({
                    ...currentValues,
                    monitors: payload.monitors,
                    hosts: payload.hosts,
                    kubernetesClusters: payload.kubernetesClusters,
                    dockerHosts: payload.dockerHosts,
                    podmanHosts: payload.podmanHosts,
                    services: payload.services,
                  } as FormValues<Incident>);
                });
              }
            },
          },
          /*
           * Hidden registrations so ModelForm.getSelectFields includes
           * hosts/kubernetesClusters/dockerHosts/services on load and submit.
           */
          {
            field: { hosts: true },
            title: "",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            showIf: () => {
              return false;
            },
          },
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
          {
            field: {
              changeMonitorStatusTo: true,
            },
            title: "Change Monitor Status to ",
            description:
              "This will change the status of all the monitors attached to this incident.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: MonitorStatus,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: "Monitor Status",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: Incident,
          id: "model-detail-incident-affected-resources",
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
              getElement: (item: Incident): ReactElement => {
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
          ],
          modelId: modelId,
        }}
      />

      <ChangeIncidentState
        incidentId={modelId}
        onActionComplete={async () => {
          await fetchData();
        }}
      />

      <IncidentMemberRoleAssignment
        incidentId={modelId}
        onMemberChange={async () => {
          await fetchData();
        }}
      />

      <div className="flex space-x-5 mt-5 mb-5 w-full justify-between">
        <InfoCard
          title={`${getAcknowledgeState()?.name || "Acknowledged"} in`}
          value={getInfoCardValue(getTimeToAcknowledge())}
          className="w-1/2"
        />
        <InfoCard
          title={`${getResolvedState()?.name || "Resolved"} in`}
          value={getInfoCardValue(getTimeToResolve())}
          className="w-1/2"
        />
      </div>

      {telemetryQuery &&
        telemetryQuery.telemetryType === TelemetryType.Log &&
        telemetryQuery.telemetryQuery && (
          <div>
            <Card title={"Logs"} description={"Logs for this incident."}>
              <DashboardLogsViewer
                id="logs-preview"
                logQuery={telemetryQuery.telemetryQuery as Query<Log>}
                limit={10}
                noLogsMessage="No logs found"
              />
            </Card>
          </div>
        )}

      {telemetryQuery &&
        telemetryQuery.telemetryType === TelemetryType.Trace &&
        telemetryQuery.telemetryQuery && (
          <div>
            <TraceTable
              spanQuery={telemetryQuery.telemetryQuery as Query<Span>}
            />
          </div>
        )}

      {telemetryQuery &&
        telemetryQuery.telemetryType === TelemetryType.Metric &&
        telemetryQuery.metricViewData && (
          <Card
            title={"Metrics"}
            description={"Metrics related to this incident."}
            rightElement={
              telemetryQuery.metricViewData.startAndEndDate ? (
                <HeaderAlert
                  icon={IconProp.Clock}
                  onClick={() => {
                    // do nothing!
                  }}
                  title={OneUptimeDate.getInBetweenDatesAsFormattedString(
                    telemetryQuery.metricViewData.startAndEndDate,
                  )}
                  alertType={HeaderAlertType.INFO}
                  colorSwatch={ColorSwatch.Blue}
                />
              ) : (
                <></>
              )
            }
          >
            <MetricView
              data={telemetryQuery.metricViewData}
              hideQueryElements={true}
              chartCssClass="rounded-lg border border-gray-200 shadow-sm"
              hideStartAndEndDate={true}
              onChange={(_data: MetricViewData) => {
                // do nothing!
              }}
            />
          </Card>
        )}

      {telemetryQuery &&
        telemetryQuery.telemetryType === TelemetryType.Exception &&
        telemetryQuery.telemetryQuery && (
          <ExceptionInstanceTable
            title="Exceptions"
            description="Exceptions related to this incident."
            query={telemetryQuery.telemetryQuery as Query<ExceptionInstance>}
          />
        )}

      <IncidentAffectedResources incidentId={modelId} />

      <EntityRunbooks incidentId={modelId} hideIfEmpty={true} />

      <IncidentFeedElement incidentId={modelId} />
    </Fragment>
  );
};

export default IncidentView;
