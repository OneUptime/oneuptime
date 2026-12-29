import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import ArchivedValuePicker from "Common/UI/Utils/ArchivedValuePicker";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import Route from "Common/Types/API/Route";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import Service from "Common/Models/DatabaseModels/Service";
import { SERVICE_MONITOR_QUERY_PARAM } from "../../Components/Service/ServiceMonitorLinks";
import MonitorTemplateCustomFieldUtil from "Common/Utils/Monitor/MonitorTemplateCustomFieldUtil";
import Label from "Common/Models/DatabaseModels/Label";
import getLabelsFormField from "../../Utils/Form/LabelsFormField";
import getMonitorTypeFormField from "../../Utils/Form/Monitor/MonitorTypeFormField";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import WebsiteDownSetupOffer from "../../Components/GuidedSetup/WebsiteDown/WebsiteDownSetupOffer";
import ModelForm, { FormType } from "Common/UI/Components/Forms/ModelForm";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import Navigation from "Common/UI/Utils/Navigation";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import ObjectID from "Common/Types/ObjectID";
import MetricQueryServices from "Common/Utils/Metrics/MetricQueryServices";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/UI/Utils/API/API";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
  FormFieldStyleType,
} from "Common/UI/Components/Forms/Types/Field";
import MonitorSteps, {
  MonitorStepSeed,
} from "../../Components/Form/Monitor/MonitorSteps";
import MonitorDraftWhoIsTold from "../../Components/Monitor/Overview/MonitorDraftWhoIsTold";
import { toProbeIds } from "../../Components/Form/Monitor/MonitorTest";
import ProbesTooOldWarning from "../../Components/Monitor/ProbesTooOldWarning";
import {
  getMonitorAddressFormFields,
  getMonitorAddressSeed,
  getMonitorAddressValues,
  withMonitorAddress,
  withMonitorAddressValues,
} from "../../Components/Form/Monitor/MonitorAddressField";
import { hasMonitorAddress } from "../../Utils/Form/Monitor/MonitorDestinationFieldCopy";
import URL from "Common/Types/API/URL";
import { isDeviceTargetMonitorType } from "Common/Utils/Monitor/DeviceMonitorTemplateUtil";
import {
  canReadMonitorDevice,
  getMonitorNetworkDeviceFormField,
} from "../../Components/Monitor/MonitorNetworkDeviceField";
import {
  MONITOR_SITE_QUERY_PARAM,
  canReadMonitorSite,
  getMonitorSiteFormField,
} from "../../Components/Monitor/MonitorSiteField";
import useIsMonitorSiteOffered from "../../Components/Monitor/useIsMonitorSiteOffered";
import DeviceWebUiUtil, {
  DEVICE_MONITOR_CHECK_QUERY_PARAM,
  DeviceMonitorCheck,
} from "Common/Utils/NetworkDevice/DeviceWebUiUtil";
import {
  isTelemetryMonitorLinkType,
  readTelemetryMonitorLinkQuery,
  TELEMETRY_MONITOR_QUERY_PARAM,
  TelemetryMonitorLinkQuery,
  TelemetryMonitorLinkSeed,
} from "../../Utils/Form/Monitor/TelemetryRule/TelemetryMonitorLink";
import MonitorStepsType from "Common/Types/Monitor/MonitorSteps";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "Common/Types/Monitor/CriteriaFilter";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import RollingTimeUtil from "Common/Types/RollingTime/RollingTimeUtil";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import MetricQueryCloudAggregation from "Common/Utils/Metrics/MetricQueryCloudAggregation";
import OneUptimeDate from "Common/Types/Date";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import MetricExplorerUrl, {
  MetricExplorerUrlParam,
  SerializedMetricFormula,
  SerializedMetricQuery,
} from "Common/Utils/Metrics/MetricExplorerUrl";
import { MetricMonitorQueryLanguage } from "Common/Types/Monitor/MonitorStepMetricMonitor";
import {
  buildFormulaConfigsFromSerializedFormulas,
  buildQueryConfigsFromSerializedQueries,
} from "../../Components/Metrics/Utils/MetricConfigReconstruct";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { getMonitoringIntervalOptions } from "../../Utils/MonitorIntervalDropdownOptions";
import Card from "Common/UI/Components/Card/Card";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import DetectionRule from "Common/Models/DatabaseModels/DetectionRule";
import ThreatIntelFeed from "Common/Models/DatabaseModels/ThreatIntelFeed";
import {
  buildDetectionRuleMonitorPrefill,
  buildThreatIntelFeedMonitorPrefill,
} from "../../Utils/SecurityEventsMonitorPrefill";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightType from "Common/Types/AI/AIInsightType";
import {
  AI_INSIGHT_MONITOR_QUERY_PARAM,
  AIInsightMetricShape,
  AIInsightMonitorContext,
  AIInsightMonitorInput,
  AIInsightMonitorSeedIds,
  buildAIInsightMonitorPrefill,
  getAIInsightMonitorBlocker,
} from "../../Utils/AIInsightMonitorPrefill";
import {
  AI_INSIGHT_MONITOR_SELECT,
  fetchAIInsightEntityKey,
  fetchAIInsightMetricShape,
  fetchAIInsightMonitorSeedIds,
  toAIInsightMonitorInput,
} from "../../Utils/AIInsightMonitorData";
import {
  LLM_MONITOR_TEMPLATE_QUERY_PARAM,
  LLM_MONITOR_UNKNOWN_TEMPLATE_ERROR,
  LlmMonitorSeedIds,
  buildLlmMonitorPrefill,
} from "../../Utils/LlmMonitorPrefill";
import { fetchLlmMonitorSeedIds } from "../../Utils/LlmMonitorData";
import {
  ProfileMonitorLink,
  buildProfileMonitorPrefill,
  readProfileMonitorLink,
} from "../../Utils/ProfileMonitorPrefill";
import {
  NETWORK_EVENT_ALERT_QUERY_PARAM,
  NETWORK_EVENT_DEVICE_QUERY_PARAM,
  NETWORK_EVENT_UNKNOWN_ALERT_ERROR,
  NetworkEventMonitorDevice,
  NetworkEventMonitorSeedIds,
  buildNetworkEventMonitorPrefill,
} from "../../Utils/NetworkEventMonitorPrefill";
import NetworkDeviceAlertPackUtil from "Common/Types/Monitor/SnmpMonitor/NetworkDeviceAlertPack";
import {
  SnmpWalkAlertPrefill,
  parseSnmpWalkAlertQuery,
} from "../../Components/NetworkDevice/SnmpWalkViewModel";
import { NetworkDeviceMonitoringMethodUtil } from "Common/Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import {
  MonitorCriteriaSeedIds,
  PING_MONITOR_INTERVAL,
  PingMonitorOrigin,
  buildPingMonitorForAddress,
} from "Common/Utils/NetworkDiscovery/PingMonitorBuilder";
import BadDataException from "Common/Types/Exception/BadDataException";
import PingMonitorSeedIds from "../../Components/NetworkDevice/PingMonitorSeedIds";
import { bindMonitorToDevice } from "../../Components/NetworkDevice/PingMonitorProvisioning";
import Probe from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import ProjectUtil from "Common/UI/Utils/Project";
import UiAnalytics from "Common/UI/Utils/Analytics";
import {
  RevenueEventName,
  RevenueFunnelStage,
} from "Common/Types/Analytics/RevenueEvent";
import ProbeUtil from "../../Utils/Probe";
import ProbeStatusProbeChoices, {
  WATCH_PROBE_QUERY_PARAM,
} from "../../Components/Form/Monitor/ProbeStatusMonitor/ProbeStatusProbeChoices";
import MonitorProbeSelectionUtil from "Common/Utils/Monitor/MonitorProbeSelectionUtil";
import { MonitorPayAsYouGoCard } from "../../Components/Billing/PayAsYouGo";
import ActiveMonitorLimitNotice, {
  ActiveMonitorLimitNoticeShowWhen,
} from "../../Components/Monitor/ActiveMonitorLimitNotice";
import {
  shouldDropDefaultMonitoringInterval,
  withDefaultMonitoringInterval,
} from "../../Utils/Form/Monitor/MonitoringIntervalDefault";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  SERVER_EMAIL_COPY,
  ServerEmail,
  cannotSendEmail,
  useServerEmail,
} from "../../Utils/ServerEmail";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";
import IncidentPostmortemActionItem from "Common/Models/DatabaseModels/IncidentPostmortemActionItem";
import PostmortemActionItemStatus from "Common/Types/Incident/PostmortemActionItemStatus";
import {
  ACTION_ITEM_MONITOR_QUERY_PARAM,
  getActionItemMonitorName,
} from "../../Components/Postmortem/ActionItems/PostmortemActionItemsModel";
import SnmpVendorTemplateUtil from "Common/Types/Monitor/SnmpMonitor/SnmpVendorTemplate";
import SnmpTableListUtil from "Common/Types/Monitor/SnmpMonitor/SnmpTableListUtil";
import Host from "Common/Models/DatabaseModels/Host";
import {
  HOST_SERVICE_MONITOR_HOST_GONE_ERROR,
  HOST_SERVICE_MONITOR_LINK_ERROR,
  HostServiceMonitorLink,
  buildHostServiceMonitorPrefill,
  isHostServiceMonitorAddress,
  readHostServiceMonitorLink,
} from "../../Utils/HostServiceMonitorPrefill";
import {
  EMPTY_MONITOR_SEED_IDS,
  MonitorSeedIds,
  fetchMonitorSeedIds,
} from "../../Utils/MonitorSeedIds";

/*
 * Candidate rolling windows for "create monitor from this explorer view" —
 * the explorer's arbitrary window snaps to the nearest one. Ordered
 * ascending in minutes.
 */
const ROLLING_TIME_CANDIDATES: Array<{
  minutes: number;
  rollingTime: RollingTime;
}> = [
  { minutes: 1, rollingTime: RollingTime.Past1Minute },
  { minutes: 5, rollingTime: RollingTime.Past5Minutes },
  { minutes: 10, rollingTime: RollingTime.Past10Minutes },
  { minutes: 15, rollingTime: RollingTime.Past15Minutes },
  { minutes: 30, rollingTime: RollingTime.Past30Minutes },
  { minutes: 60, rollingTime: RollingTime.Past1Hour },
  { minutes: 120, rollingTime: RollingTime.Past2Hours },
  { minutes: 180, rollingTime: RollingTime.Past3Hours },
  { minutes: 360, rollingTime: RollingTime.Past6Hours },
  { minutes: 720, rollingTime: RollingTime.Past12Hours },
  // Past1Hours is the enum's (historically misnamed) "Past 1 Day" member.
  { minutes: 1440, rollingTime: RollingTime.Past1Hours },
  { minutes: 2880, rollingTime: RollingTime.Past2Days },
  { minutes: 4320, rollingTime: RollingTime.Past3Days },
  { minutes: 10080, rollingTime: RollingTime.Past7Days },
  { minutes: 20160, rollingTime: RollingTime.Past14Days },
  { minutes: 43200, rollingTime: RollingTime.Past30Days },
  { minutes: 86400, rollingTime: RollingTime.Past60Days },
  { minutes: 129600, rollingTime: RollingTime.Past90Days },
  { minutes: 259200, rollingTime: RollingTime.Past180Days },
  { minutes: 525600, rollingTime: RollingTime.Past365Days },
];

// The window of the view a "create monitor" link was made from, when it has one.
function getLinkedViewWindow(): InBetween<Date> | null {
  const startTimeParam: string | null = Navigation.getQueryStringByName(
    MetricExplorerUrlParam.StartTime,
  );
  const endTimeParam: string | null = Navigation.getQueryStringByName(
    MetricExplorerUrlParam.EndTime,
  );

  if (
    !startTimeParam ||
    !endTimeParam ||
    !OneUptimeDate.isValidDateString(startTimeParam) ||
    !OneUptimeDate.isValidDateString(endTimeParam)
  ) {
    return null;
  }

  const startDate: Date = OneUptimeDate.fromString(startTimeParam);
  const endDate: Date = OneUptimeDate.fromString(endTimeParam);

  if (
    !Number.isFinite(endDate.getTime() - startDate.getTime()) ||
    endDate.getTime() <= startDate.getTime()
  ) {
    return null;
  }

  return new InBetween<Date>(startDate, endDate);
}

/*
 * The queries of a monitor made from a metric view, read in the monitor's
 * intervals instead of the view's: each that had the view's default
 * aggregation takes the monitor's (MetricQueryCloudAggregation). A Service
 * Bus namespace's messages waiting, read as the average of its queues in a
 * view of 4 hours, add up by the minute in a monitor of 3; a picked
 * aggregation stays. A link without a window was made from the explorer's
 * default hour.
 */
export function getMetricViewMonitorQueryConfigs(data: {
  queryConfigs: Array<MetricQueryConfigData>;
  viewWindow: InBetween<Date> | null;
  rollingTime: RollingTime;
}): Array<MetricQueryConfigData> {
  const viewWindow: InBetween<Date> =
    data.viewWindow ||
    RollingTimeUtil.convertToStartAndEndDate(RollingTime.Past1Hour);

  return MetricQueryCloudAggregation.withQueriesFollowingInterval({
    queryConfigs: data.queryConfigs,
    from: MetricQueryCloudAggregation.getRangeReadInterval({
      startDate: viewWindow.startValue,
      endDate: viewWindow.endValue,
    }),
    to: MetricQueryCloudAggregation.getMetricMonitorReadInterval({
      rollingTime: data.rollingTime,
    }),
  });
}

function getNearestRollingTimeForWindow(): RollingTime {
  const window: InBetween<Date> | null = getLinkedViewWindow();

  // No window on the link — fall back to the explorer's default hour.
  if (!window) {
    return RollingTime.Past1Hour;
  }

  const windowMinutes: number =
    (window.endValue.getTime() - window.startValue.getTime()) / 60000;

  let nearest: { minutes: number; rollingTime: RollingTime } =
    ROLLING_TIME_CANDIDATES[0]!;

  for (const candidate of ROLLING_TIME_CANDIDATES) {
    if (
      Math.abs(candidate.minutes - windowMinutes) <
      Math.abs(nearest.minutes - windowMinutes)
    ) {
      nearest = candidate;
    }
  }

  return nearest.rollingTime;
}

/*
 * The description a "create monitor" deep link may ask for (the Database
 * metric chart sends "Created from database <name>."), used in place of the
 * Metric Explorer wording. It is typed text from a URL, so it is trimmed and
 * capped; the person can still edit it in the form.
 */
export const MONITOR_DESCRIPTION_QUERY_PARAM: string = "monitorDescription";
export const MAX_REQUESTED_MONITOR_DESCRIPTION_LENGTH: number = 500;

/**
 * The pre-seeded description of a monitor created from a metric view: the
 * link's requested description, trimmed and capped at
 * MAX_REQUESTED_MONITOR_DESCRIPTION_LENGTH characters, or the Metric
 * Explorer wording when the link asks for none.
 */
export function getMetricViewMonitorDescription(data: {
  metricDisplayName: string;
  requestedDescription: string | null | undefined;
}): string {
  const requested: string = Array.from((data.requestedDescription || "").trim())
    .slice(0, MAX_REQUESTED_MONITOR_DESCRIPTION_LENGTH)
    .join("")
    .trim();

  return (
    requested ||
    `Created from the Metric Explorer view for ${data.metricDisplayName}.`
  );
}

/*
 * One config of a metric view that may carry thresholds — a query or a
 * formula — with the alias a criteria compares it by.
 */
interface MetricViewThresholdSource {
  metricAlias: string;
  warningThreshold: number | undefined;
  criticalThreshold: number | undefined;
}

/*
 * What to Monitor's More fields: the description, the labels, for a monitor
 * that checks a host the network device it checks (issue #9545), and the
 * network site the monitor is at (issue #22009), folded at the end of the
 * step. None is needed on the way to a first monitor - the step asks only
 * what to monitor, where it is and what to call it - and the section says
 * "Configured" once one is filled in (a template's labels, a device's page's
 * device, a site's page's site). Built once, so the fields fold under the
 * one header.
 */
const MONITOR_INFO_MORE_FIELDS: FormFieldCollapsibleSection<Monitor> =
  getAdvancedFormSection<Monitor>();

function buildThresholdCriteriaInstance(input: {
  name: string;
  description: string;
  filters: Array<CriteriaFilter>;
}): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();

  instance.data = {
    id: ObjectID.generate().toString(),
    monitorStatusId: undefined,
    filterCondition: FilterCondition.Any,
    filters: input.filters,
    incidents: [],
    alerts: [],
    changeMonitorStatus: false,
    createIncidents: false,
    createAlerts: false,
    isEnabled: true,
    name: input.name,
    description: input.description,
  };

  return instance;
}

const MonitorCreate: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const isSiteOffered: boolean = useIsMonitorSiteOffered();
  // Whether the server can email the project's owners, as the card says.
  const serverEmail: ServerEmail = useServerEmail();
  const monitorTemplateId: string | null =
    Navigation.getQueryStringByName("monitorTemplateId");

  /*
   * A plain Create Monitor - opened with nothing in its address but, at
   * most, the type to start on - and not a template's, an action item's, a
   * device's or a chart's monitor, each of which is a job of its own. Only
   * it offers the guided setup (#7054).
   */
  const isPlainCreate: boolean = useMemo((): boolean => {
    // The address as the page reads its other parameters (Navigation).
    return Array.from(
      new URLSearchParams(Navigation.getQueryString()).keys(),
    ).every((key: string): boolean => {
      return key === "monitorType";
    });
  }, []);

  const [isLoading, setIsLoading] = useState<boolean>(
    Boolean(monitorTemplateId),
  );
  const [error, setError] = useState<string>("");
  const [initialValues, setInitialValues] = useState<JSONObject>({});
  // "Create Monitor" from a Service's Monitors tab (?serviceId=..., #11677).
  const linkToServiceId: MutableRefObject<ObjectID | null> =
    useRef<ObjectID | null>(null);
  const [linkedServiceName, setLinkedServiceName] = useState<string>("");

  // What a "Create monitor" link from an explorer shows, for the criteria.
  const [seedQuery, setSeedQuery] = useState<
    TelemetryMonitorLinkSeed | undefined
  >(undefined);

  /*
   * What a link fills in on the new monitor's step besides its criteria: a
   * device's web UI address ("Monitor web UI"), for the type it is for.
   */
  const [seedStep, setSeedStep] = useState<MonitorStepSeed | undefined>(
    undefined,
  );

  /*
   * Probe picker state. Probes used to be chosen for you after the monitor was
   * created (every probe flagged "auto enable on new monitors"), with no way to
   * say which probe should watch this particular resource. The picker starts
   * out on exactly that default set, so leaving it alone keeps the old
   * behaviour and changing it is now possible.
   */
  const [probeOptions, setProbeOptions] = useState<Array<DropdownOption>>([]);
  const [defaultProbeIds, setDefaultProbeIds] = useState<Array<string> | null>(
    null,
  );
  const [isLoadingProbes, setIsLoadingProbes] = useState<boolean>(true);

  /*
   * Probes pinned by a "Create Ping Monitor" deep link from a monitor-backed
   * device (see preSeedPingMonitorForMonitorBackedDevice). Kept apart from
   * defaultProbeIds on purpose: loadProbes and the pre-seed run concurrently
   * and would otherwise race on one setter, with whichever finished last
   * silently winning the form. The merge before the render prefers this one
   * whenever it is set and the loaded probe list contains it.
   */
  const [deviceProbeIds, setDeviceProbeIds] = useState<Array<string> | null>(
    null,
  );

  /*
   * The device a monitor created from that deep link is bound to afterwards
   * (NetworkDevice.monitorId), and the loading gate for the bind itself. A
   * ref rather than state: onSuccess is its only reader and nothing renders
   * from it.
   */
  const bindToNetworkDeviceId: MutableRefObject<ObjectID | null> =
    useRef<ObjectID | null>(null);
  const [isBinding, setIsBinding] = useState<boolean>(false);

  /*
   * The postmortem action item a monitor created from its link is for
   * (#6801): once the monitor exists, the item names it and is done. A ref,
   * as the device's: onSuccess is its only reader.
   */
  const linkToActionItemId: MutableRefObject<ObjectID | null> =
    useRef<ObjectID | null>(null);

  /*
   * The template's custom field defaults, carried to onBeforeCreate.
   *
   * Every other template default reaches the new monitor through a form field
   * seeded from initialValues, but custom fields have no input on this form —
   * they are edited on the monitor's own Custom Fields page after it exists —
   * so a value put in initialValues would simply never be submitted. Applying
   * it at create time instead is what makes a monitor a person makes from a
   * template carry the same defaults as one an auto-import rule provisions
   * from it (issue #3548). A ref for the same reason as the bind above:
   * nothing renders from it.
   */
  const templateCustomFields: MutableRefObject<JSONObject | null> =
    useRef<JSONObject | null>(null);

  const loadProbes: () => Promise<void> = async (): Promise<void> => {
    try {
      const [probes, project]: [Array<Probe>, Project | null] =
        await Promise.all([
          ProbeUtil.getAllProbes(),
          ModelAPI.getItem<Project>({
            modelType: Project,
            id: ProjectUtil.getCurrentProjectId()!,
            select: {
              doNotAddGlobalProbesByDefaultOnNewMonitors: true,
            },
          }),
        ]);

      setProbeOptions(
        probes
          .filter((probe: Probe) => {
            return Boolean(probe._id);
          })
          .map((probe: Probe) => {
            return {
              label: probe.name?.toString() || "Probe",
              value: probe._id!.toString(),
            };
          }),
      );

      setDefaultProbeIds(
        MonitorProbeSelectionUtil.getDefaultSelectedProbeIds({
          probes: probes.map((probe: Probe) => {
            return {
              id: probe._id?.toString() || "",
              isGlobalProbe: Boolean(probe.isGlobalProbe),
              shouldAutoEnableProbeOnNewMonitors: Boolean(
                probe.shouldAutoEnableProbeOnNewMonitors,
              ),
              connectionStatus: probe.connectionStatus,
              lastAlive: probe.lastAlive,
            };
          }),
          doNotAddGlobalProbesByDefaultOnNewMonitors:
            project?.doNotAddGlobalProbesByDefaultOnNewMonitors,
        }),
      );
    } catch {
      /*
       * Non-fatal. With no probe list the picker is hidden and no "probes"
       * value is submitted, so the server keeps assigning the defaults exactly
       * as it did before - creating a monitor must not be blocked by this.
       */
      setProbeOptions([]);
      setDefaultProbeIds(null);
    }

    setIsLoadingProbes(false);
  };

  useEffect(() => {
    loadProbes().catch(() => {
      setIsLoadingProbes(false);
    });
  }, []);

  /*
   * "Create monitor from this view" deep link from the metric explorer:
   * pre-seed a Metric monitor from the shared serializer's
   * metricQueries/metricFormulas params (plus the window → rolling time, and
   * the description a link asks for — see getMetricViewMonitorDescription).
   * Any warning/critical thresholds on the queries or the formulas become
   * generated warning/critical criteria on their aliases; otherwise
   * criteria stay at the form's defaults. Template links take priority —
   * they carry full steps.
   */
  const preSeedFromMetricExplorerLink: (
    rawMetricQueries: string,
  ) => Promise<void> = async (rawMetricQueries: string): Promise<void> => {
    const serializedQueries: Array<SerializedMetricQuery> =
      MetricExplorerUrl.parseMetricQueriesParam(rawMetricQueries);

    if (serializedQueries.length === 0) {
      return;
    }

    const rawMetricFormulas: string | null = Navigation.getQueryStringByName(
      MetricExplorerUrlParam.MetricFormulas,
    );
    const serializedFormulas: Array<SerializedMetricFormula> = rawMetricFormulas
      ? MetricExplorerUrl.parseMetricFormulasParam(rawMetricFormulas)
      : [];

    /*
     * A view read for some services (issue #6266) makes a monitor limited to
     * them: a Metrics monitor keeps its services on its step and reads every
     * query for them, never a query's own.
     */
    const fromView: {
      queryConfigs: Array<MetricQueryConfigData>;
      serviceIds: Array<string>;
    } = MetricQueryServices.takeServiceIds(
      buildQueryConfigsFromSerializedQueries(serializedQueries),
    );
    const queryConfigs: Array<MetricQueryConfigData> = fromView.queryConfigs;
    const formulaConfigs: Array<MetricFormulaConfigData> =
      buildFormulaConfigsFromSerializedFormulas(
        serializedFormulas,
        queryConfigs.length,
      );

    const monitorSteps: MonitorStepsType = new MonitorStepsType();
    const monitorStep: MonitorStep | undefined =
      monitorSteps.data?.monitorStepsInstanceArray[0];

    if (!monitorStep || !monitorStep.data) {
      return;
    }

    const rollingTime: RollingTime = getNearestRollingTimeForWindow();

    monitorStep.data.metricMonitor = {
      metricViewConfig: {
        queryConfigs: getMetricViewMonitorQueryConfigs({
          queryConfigs,
          viewWindow: getLinkedViewWindow(),
          rollingTime,
        }),
        formulaConfigs: formulaConfigs,
      },
      rollingTime: rollingTime,
      ...(fromView.serviceIds.length > 0
        ? {
            telemetryServiceIds: fromView.serviceIds.map(
              (serviceId: string): ObjectID => {
                return new ObjectID(serviceId);
              },
            ),
          }
        : {}),
    };

    /*
     * The MonitorSteps form only auto-fills the default (operational)
     * monitor status when it bootstraps WITHOUT an initial value, so a
     * pre-seeded MonitorSteps must carry it itself — otherwise
     * validation blocks the criteria step with "Default Monitor Status
     * is required" until the user finds the dropdown manually.
     */
    try {
      const monitorStatusList: ListResult<MonitorStatus> =
        await ModelAPI.getList({
          modelType: MonitorStatus,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            isOperationalState: true,
            priority: true,
          },
          sort: {
            priority: SortOrder.Ascending,
          },
        });

      const operationalStatus: MonitorStatus | undefined =
        monitorStatusList.data.find((status: MonitorStatus) => {
          return status.isOperationalState;
        });

      if (operationalStatus?.id) {
        monitorSteps.setDefaultMonitorStatusId(operationalStatus.id);
      }
    } catch {
      // Recoverable: the user can still pick the default status in the form.
    }

    const warningFilters: Array<CriteriaFilter> = [];
    const criticalFilters: Array<CriteriaFilter> = [];

    /*
     * Every config that can carry a threshold, the queries first. A
     * formula's threshold is compared on the formula's own alias, which the
     * monitor evaluates like a query's (MetricMonitorCriteria resolves an
     * alias to a query, else to a formula), and a reconstructed formula
     * always has one (buildFormulaConfigsFromSerializedFormulas letters it
     * after the queries). A view whose number IS a formula puts its
     * threshold there — the queue page's link for a RabbitMQ queue's depth
     * adds up its ready and unacknowledged queries — and the monitor used
     * to open without it. With the queries first, a link without formula
     * thresholds builds exactly the criteria it always did.
     */
    const thresholdSources: Array<MetricViewThresholdSource> = [
      ...queryConfigs.map(
        (queryConfig: MetricQueryConfigData): MetricViewThresholdSource => {
          return {
            metricAlias: queryConfig.metricAliasData?.metricVariable || "",
            warningThreshold: queryConfig.warningThreshold,
            criticalThreshold: queryConfig.criticalThreshold,
          };
        },
      ),
      ...formulaConfigs.map(
        (formulaConfig: MetricFormulaConfigData): MetricViewThresholdSource => {
          return {
            metricAlias: formulaConfig.metricAliasData?.metricVariable || "",
            warningThreshold: formulaConfig.warningThreshold,
            criticalThreshold: formulaConfig.criticalThreshold,
          };
        },
      ),
    ];

    for (const thresholdSource of thresholdSources) {
      const metricAlias: string = thresholdSource.metricAlias;

      const buildFilter: (thresholdValue: number) => CriteriaFilter = (
        thresholdValue: number,
      ): CriteriaFilter => {
        return {
          checkOn: CheckOn.MetricValue,
          filterType: FilterType.GreaterThan,
          value: thresholdValue,
          metricMonitorOptions: {
            metricAggregationType: EvaluateOverTimeType.AnyValue,
            ...(metricAlias ? { metricAlias: metricAlias } : {}),
          },
        };
      };

      if (thresholdSource.criticalThreshold !== undefined) {
        criticalFilters.push(buildFilter(thresholdSource.criticalThreshold));
      }

      if (thresholdSource.warningThreshold !== undefined) {
        warningFilters.push(buildFilter(thresholdSource.warningThreshold));
      }
    }

    const criteriaInstances: Array<MonitorCriteriaInstance> = [];

    if (criticalFilters.length > 0) {
      criteriaInstances.push(
        buildThresholdCriteriaInstance({
          name: "Critical",
          description:
            "Generated from the critical threshold on the metric explorer view.",
          filters: criticalFilters,
        }),
      );
    }

    if (warningFilters.length > 0) {
      criteriaInstances.push(
        buildThresholdCriteriaInstance({
          name: "Warning",
          description:
            "Generated from the warning threshold on the metric explorer view.",
          filters: warningFilters,
        }),
      );
    }

    if (criteriaInstances.length > 0) {
      const monitorCriteria: MonitorCriteria = new MonitorCriteria();
      monitorCriteria.data = {
        monitorCriteriaInstanceArray: criteriaInstances,
      };
      monitorStep.data.monitorCriteria = monitorCriteria;
    }

    /*
     * Named after what the monitor watches: the view's first formula when
     * it has a title — a formula is the number the view derives from its
     * queries (a RabbitMQ queue's depth, not its "ready" part) — else the
     * first query, by title or metric name.
     */
    const firstQuery: SerializedMetricQuery = serializedQueries[0]!;
    const firstFormula: SerializedMetricFormula | undefined =
      serializedFormulas[0];
    const metricDisplayName: string =
      firstFormula?.alias?.title?.trim() ||
      firstQuery.alias?.title?.trim() ||
      firstQuery.metricName.trim() ||
      "Metric";

    setInitialValues({
      name: `${metricDisplayName} Monitor`,
      description: getMetricViewMonitorDescription({
        metricDisplayName: metricDisplayName,
        requestedDescription: Navigation.getQueryStringByName(
          MONITOR_DESCRIPTION_QUERY_PARAM,
        ),
      }),
      monitorType: MonitorType.Metrics,
      monitorSteps: monitorSteps.toJSON(),
      monitoringInterval: "*/5 * * * *",
    });
  };

  /*
   * "Create monitor" from the Metrics > PromQL explorer (#11684): seeds a
   * Metrics monitor in PromQL mode carrying the expression from ?promQL=.
   */
  const preSeedFromPromQLLink: (rawPromQL: string) => Promise<void> = async (
    rawPromQL: string,
  ): Promise<void> => {
    const trimmedQuery: string = rawPromQL.trim();
    if (!trimmedQuery) {
      return;
    }

    const monitorSteps: MonitorStepsType = new MonitorStepsType();
    const monitorStep: MonitorStep | undefined =
      monitorSteps.data?.monitorStepsInstanceArray[0];

    if (!monitorStep || !monitorStep.data) {
      return;
    }

    const rollingTime: RollingTime = getNearestRollingTimeForWindow();

    monitorStep.data.metricMonitor = {
      queryLanguage: MetricMonitorQueryLanguage.PromQL,
      promQLQuery: trimmedQuery,
      metricViewConfig: {
        queryConfigs: [],
        formulaConfigs: [],
      },
      rollingTime: rollingTime,
    };

    try {
      const monitorStatusList: ListResult<MonitorStatus> =
        await ModelAPI.getList({
          modelType: MonitorStatus,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            isOperationalState: true,
            priority: true,
          },
          sort: {
            priority: SortOrder.Ascending,
          },
        });

      const operationalStatus: MonitorStatus | undefined =
        monitorStatusList.data.find((status: MonitorStatus) => {
          return status.isOperationalState;
        });

      if (operationalStatus?.id) {
        monitorSteps.setDefaultMonitorStatusId(operationalStatus.id);
      }
    } catch {
      // Recoverable: the user can still pick the default status in the form.
    }

    const shortLabel: string =
      trimmedQuery.length > 60
        ? `${trimmedQuery.slice(0, 57)}...`
        : trimmedQuery;

    setInitialValues({
      name: `${shortLabel} Monitor`,
      description: translator.translateTemplate(
        "Monitors PromQL query: {{query}}",
        { query: trimmedQuery },
      ),
      monitorType: MonitorType.Metrics,
      monitorSteps: monitorSteps.toJSON(),
      monitoringInterval: "*/5 * * * *",
    });
  };

  /*
   * "Monitor web UI" on a device's Monitors card (DeviceWebUiUtil): a
   * Website monitor of the device's management page, https on the address
   * its probe polls, with self-signed certificates allowed - a switch's or
   * a firewall's management page almost always has one - checked from the
   * device's own probe, which can reach it where the project's global
   * probes usually cannot. The form opens on it for the person to read and
   * change (http, a port, a path) before saving; the criteria are the
   * Website monitor's usual ones, seeded by the form (seedStep).
   *
   * An unreadable device, or one with no address a URL can carry, still
   * opens a Website monitor, with the URL left to fill in.
   */
  const preSeedWebUiMonitorForDevice: (data: {
    device: NetworkDevice | null;
  }) => void = (data: { device: NetworkDevice | null }): void => {
    const deviceName: string = data.device?.name?.trim() || "";
    const webUiUrl: URL | null = DeviceWebUiUtil.getUrl(
      data.device?.hostname || "",
    );

    setSeedStep(
      webUiUrl
        ? {
            monitorType: MonitorType.Website,
            monitorDestination: webUiUrl,
            allowSelfSignedCertificates: true,
          }
        : undefined,
    );

    setDeviceProbeIds(
      data.device?.probeId ? [data.device.probeId.toString()] : null,
    );

    setInitialValues({
      name: deviceName
        ? translator.translateTemplate("{{deviceName}} web UI", {
            deviceName: deviceName,
          })
        : translator.translateTemplate("Network device web UI"),
      description: deviceName
        ? translator.translateTemplate(
            "Checks that the web UI of the {{deviceName}} network device answers.",
            { deviceName: deviceName },
          )
        : translator.translateTemplate(
            "Checks that a network device's web UI answers.",
          ),
      monitorType: MonitorType.Website,
    });
  };

  /*
   * "Create Ping Monitor" from a monitor-backed device's Overview or
   * Monitors page — the second shape the Network Device deep link can take.
   *
   * A monitor-backed device is polled by nothing: the monitor bound through
   * NetworkDevice.monitorId IS its health, and until one is bound its status
   * reads "Pending" forever (OneUptime/oneuptime#3447). So the form opens on
   * the same Ping monitor the discovery import and the device list's bulk
   * action build — type, interval, criteria, incident suppression — pointed
   * at the device's address, and onSuccess binds it to the device
   * (bindCreatedMonitorToDevice) instead of leaving the operator to find the
   * binding under the device's Settings by hand.
   *
   * Seeding the SNMP shape here would be wrong twice over: a Network Device
   * monitor expects a device a probe walks, and creating it binds nothing.
   */
  const preSeedPingMonitorForMonitorBackedDevice: (data: {
    networkDeviceId: string;
    device: NetworkDevice;
  }) => Promise<void> = async (data: {
    networkDeviceId: string;
    device: NetworkDevice;
  }): Promise<void> => {
    let monitor: Monitor;

    try {
      /*
       * A project missing an operational status or a severity throws an
       * operator-facing message that names the fix; it replaces the form
       * rather than opening one that cannot be saved.
       */
      const seedIds: MonitorCriteriaSeedIds =
        await PingMonitorSeedIds.resolve();

      monitor = buildPingMonitorForAddress({
        projectId: ProjectUtil.getCurrentProjectId()!,
        address: data.device.hostname || "",
        deviceName: data.device.name || "",
        seedIds: seedIds,
        origin: PingMonitorOrigin.DevicePage,
        // Its criteria's words in the reader's language (#6542).
        translator: translator,
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      return;
    }

    bindToNetworkDeviceId.current = new ObjectID(data.networkDeviceId);

    /*
     * A device switched from SNMP to monitor-backed keeps its probe, and that
     * probe is the one that can reach it: the project's defaults include
     * global probes on the public internet, which cannot reach an RFC1918
     * address and would drive the device straight to "Offline" — a worse
     * answer than "Pending", because it reads as an outage. A device with no
     * probe of its own falls through to the defaults, which the operator can
     * change on the Probes step. The pin also needs the probe list to have
     * loaded this probe — the merge before the render checks that, so a
     * failed load submits no selection rather than an empty one.
     */
    setDeviceProbeIds(
      data.device.probeId ? [data.device.probeId.toString()] : null,
    );

    setInitialValues({
      name: monitor.name || "",
      description: monitor.description || "",
      monitorType: MonitorType.Ping,
      monitorSteps: monitor.monitorSteps!.toJSON(),
      monitoringInterval: PING_MONITOR_INTERVAL,
    });
  };

  /*
   * "Create monitor for this device" deep link from the Network Device
   * pages. What it seeds depends on how the device is monitored:
   *
   *   SNMP           - pre-select the Network Device type, reference the
   *                    device in the step, and seed the Recommended Alert
   *                    Pack criteria (device unreachable → incident,
   *                    interface down → incident, utilization / errors →
   *                    alerts) so alerting on a device is one
   *                    review-and-save instead of assembling the monitor by
   *                    hand.
   *   Monitor-backed - a Ping monitor on the device's address, bound to the
   *                    device once created; see
   *                    preSeedPingMonitorForMonitorBackedDevice.
   *
   * The device is read once, up front, because the branch needs its
   * monitoring method and the Ping branch needs its address and probe.
   *
   * "Alert on it" on the device's SNMP Walk page (issue #5184) comes here
   * too, naming one OID the device collects (snmpOid, with its type and the
   * value the walk read): the monitor then opens with one criteria on that
   * OID instead of the pack.
   */
  /*
   * The probe's name names the monitor. A probe that cannot be read (gone,
   * or not this project's) still leaves the type picked; the step form
   * then falls back to its usual defaults.
   */
  const preSeedFromWatchProbeLink: (probeId: string) => Promise<void> = async (
    probeId: string,
  ): Promise<void> => {
    let probeName: string = "";

    try {
      const probes: Array<Probe> = await ProbeUtil.getAllProbes();
      const probe: Probe | undefined = probes.find((item: Probe): boolean => {
        return item._id?.toString().toLowerCase() === probeId.toLowerCase();
      });

      probeName = probe?.name?.toString() || "";
    } catch {
      // Recoverable: the monitor type is still preselected below.
    }

    const monitorName: string =
      ProbeStatusProbeChoices.getMonitorNameForProbe(probeName);

    setInitialValues({
      monitorType: MonitorType.ProbeStatus,
      ...(monitorName ? { name: monitorName } : {}),
    });
  };

  const preSeedFromNetworkDeviceLink: (
    networkDeviceId: string,
  ) => Promise<void> = async (networkDeviceId: string): Promise<void> => {
    let device: NetworkDevice | null = null;

    try {
      device = await ModelAPI.getItem({
        modelType: NetworkDevice,
        id: new ObjectID(networkDeviceId),
        select: {
          name: true,
          hostname: true,
          monitoringMethod: true,
          probeId: true,
          // The pack adds a per-row health criteria for each of its tables.
          snmpTables: true,
          oidTemplate: {
            tables: true,
          },
          // And a SAN switch's Fibre Channel alerts, by its platform.
          sysObjectId: true,
          sysDescr: true,
        },
      });
    } catch {
      /*
       * Recoverable: an unreadable device seeds the SNMP shape with a
       * generic name, exactly as before this branched — the monitoring
       * method parses NULL as SNMP, which is what every device was.
       */
    }

    /*
     * "Monitor web UI" on the device's Monitors card: a Website monitor of
     * the device's management page, whatever polls the device.
     */
    if (
      Navigation.getQueryStringByName(DEVICE_MONITOR_CHECK_QUERY_PARAM) ===
      DeviceMonitorCheck.WebUi
    ) {
      preSeedWebUiMonitorForDevice({ device: device });
      return;
    }

    if (
      device &&
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(device.monitoringMethod)
    ) {
      await preSeedPingMonitorForMonitorBackedDevice({
        networkDeviceId: networkDeviceId,
        device: device,
      });
      return;
    }

    const monitorSteps: MonitorStepsType = new MonitorStepsType();
    const monitorStep: MonitorStep | undefined =
      monitorSteps.data?.monitorStepsInstanceArray[0];

    if (!monitorStep || !monitorStep.data) {
      return;
    }

    monitorStep.data.networkDeviceMonitor = {
      networkDeviceId: networkDeviceId,
      // Deprecated collection fields — kept for step-shape compatibility.
      monitorInterfaces: true,
      collectEndpoints: false,
      oids: [],
    };

    const deviceName: string = device?.name || "";

    const walkedOid: SnmpWalkAlertPrefill | null = parseSnmpWalkAlertQuery({
      snmpOid: Navigation.getQueryStringByName("snmpOid"),
      snmpOidType: Navigation.getQueryStringByName("snmpOidType"),
      snmpOidValue: Navigation.getQueryStringByName("snmpOidValue"),
    });

    try {
      const monitorStatusList: ListResult<MonitorStatus> =
        await ModelAPI.getList({
          modelType: MonitorStatus,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            isOperationalState: true,
            isOfflineState: true,
            priority: true,
          },
          sort: {
            priority: SortOrder.Ascending,
          },
        });

      const operationalStatus: MonitorStatus | undefined =
        monitorStatusList.data.find((status: MonitorStatus) => {
          return status.isOperationalState;
        });

      if (operationalStatus?.id) {
        monitorSteps.setDefaultMonitorStatusId(operationalStatus.id);
      }

      const offlineStatus: MonitorStatus | undefined =
        monitorStatusList.data.find((status: MonitorStatus) => {
          return status.isOfflineState;
        });

      const recommendedCriteria: Array<MonitorCriteriaInstance> = walkedOid
        ? [
            NetworkDeviceAlertPackUtil.buildOidValueCriteriaInstance({
              oid: walkedOid.oid,
              name: walkedOid.oidName,
              checkOn: walkedOid.checkOn,
              filterType: walkedOid.filterType,
              value: walkedOid.value,
              description: walkedOid.description,
            }),
          ]
        : NetworkDeviceAlertPackUtil.buildCriteriaInstances({
            downMonitorStatusId: offlineStatus?.id || undefined,
            // SNMP failing on a device that answers ping is up (issue #11071).
            upMonitorStatusId: operationalStatus?.id || undefined,
            tables: SnmpTableListUtil.resolveEffectiveTables({
              templateTables: device?.oidTemplate?.tables,
              deviceTables: device?.snmpTables,
            }).tables,
            vendorTemplateId: SnmpVendorTemplateUtil.matchDevice({
              sysObjectId: device?.sysObjectId || undefined,
              sysDescr: device?.sysDescr || undefined,
            })?.id,
          });

      if (recommendedCriteria.length > 0) {
        const monitorCriteria: MonitorCriteria = new MonitorCriteria();
        monitorCriteria.data = {
          monitorCriteriaInstanceArray: recommendedCriteria,
        };
        monitorStep.data.monitorCriteria = monitorCriteria;
      }
    } catch {
      // Recoverable: the user can still pick statuses / criteria manually.
    }

    if (walkedOid) {
      setInitialValues({
        name: deviceName
          ? translator.translateTemplate("{{deviceName}}: {{oidName}}", {
              deviceName: deviceName,
              oidName: walkedOid.oidName,
            })
          : walkedOid.oidName,
        description: deviceName
          ? translator.translateTemplate(
              "Alerts on {{oidName}} of the {{deviceName}} network device.",
              { oidName: walkedOid.oidName, deviceName: deviceName },
            )
          : translator.translateTemplate(
              "Alerts on {{oidName}} of a registered network device.",
              { oidName: walkedOid.oidName },
            ),
        monitorType: MonitorType.NetworkDevice,
        monitorSteps: monitorSteps.toJSON(),
      });
      return;
    }

    setInitialValues({
      name: deviceName
        ? translator.translateTemplate("{{deviceName}} Monitor", {
            deviceName: deviceName,
          })
        : translator.translateTemplate("Network Device Monitor"),
      description: deviceName
        ? translator.translateTemplate(
            "Alerts on the {{deviceName}} network device.",
            { deviceName: deviceName },
          )
        : translator.translateTemplate(
            "Alerts on a registered network device.",
          ),
      monitorType: MonitorType.NetworkDevice,
      monitorSteps: monitorSteps.toJSON(),
    });
  };

  /*
   * "Create Monitor" deep link from a detection rule (Security Events →
   * Detection Rules): pre-select the Security Events type and seed a step
   * scoped to the Detection Finding rows that rule writes, so the monitor
   * watches the rule's rate rather than the raw event stream.
   */
  const preSeedFromDetectionRuleLink: (
    detectionRuleId: string,
  ) => Promise<void> = async (detectionRuleId: string): Promise<void> => {
    let ruleName: string = "";

    try {
      const rule: DetectionRule | null = await ModelAPI.getItem({
        modelType: DetectionRule,
        id: new ObjectID(detectionRuleId),
        select: {
          name: true,
        },
      });
      ruleName = rule?.name || "";
    } catch {
      // Recoverable: the monitor name just falls back to a generic one.
    }

    let operationalStatusId: ObjectID | null = null;

    try {
      const monitorStatusList: ListResult<MonitorStatus> =
        await ModelAPI.getList({
          modelType: MonitorStatus,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            isOperationalState: true,
            priority: true,
          },
          sort: {
            priority: SortOrder.Ascending,
          },
        });

      const operationalStatus: MonitorStatus | undefined =
        monitorStatusList.data.find((status: MonitorStatus) => {
          return status.isOperationalState;
        });

      operationalStatusId = operationalStatus?.id || null;
    } catch {
      // Recoverable: the user can still pick the default status in the form.
    }

    setInitialValues(
      buildDetectionRuleMonitorPrefill({
        /*
         * The id scopes the monitor's filter; the name is display only,
         * so its fallback affects nothing but the monitor's title.
         */
        ruleId: detectionRuleId,
        ruleName: ruleName || "Detection rule",
        operationalStatusId,
      }),
    );
  };

  /*
   * "Create Monitor" deep link from a threat intel feed (Security Events
   * → Threat Intel): the detection-rule flow's twin, seeded with a step
   * scoped to the Threat Intel finding rows the matcher writes for that
   * feed.
   */
  const preSeedFromThreatIntelFeedLink: (
    threatIntelFeedId: string,
  ) => Promise<void> = async (threatIntelFeedId: string): Promise<void> => {
    let feedName: string = "";

    try {
      const feed: ThreatIntelFeed | null = await ModelAPI.getItem({
        modelType: ThreatIntelFeed,
        id: new ObjectID(threatIntelFeedId),
        select: {
          name: true,
        },
      });
      feedName = feed?.name || "";
    } catch {
      // Recoverable: the monitor name just falls back to a generic one.
    }

    let operationalStatusId: ObjectID | null = null;

    try {
      const monitorStatusList: ListResult<MonitorStatus> =
        await ModelAPI.getList({
          modelType: MonitorStatus,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            isOperationalState: true,
            priority: true,
          },
          sort: {
            priority: SortOrder.Ascending,
          },
        });

      const operationalStatus: MonitorStatus | undefined =
        monitorStatusList.data.find((status: MonitorStatus) => {
          return status.isOperationalState;
        });

      operationalStatusId = operationalStatus?.id || null;
    } catch {
      // Recoverable: the user can still pick the default status in the form.
    }

    setInitialValues(
      buildThreatIntelFeedMonitorPrefill({
        feedId: threatIntelFeedId,
        feedName: feedName || "Threat intel feed",
        operationalStatusId,
      }),
    );
  };

  /*
   * "Create Monitor" deep link from an AI insight: open on the monitor
   * AIInsightMonitorPrefill builds from it — the type, the scope and a
   * criteria that opens an incident on the condition the detector found.
   * The insight is read here rather than carried in the link, so the link
   * stays short whatever the evidence holds.
   *
   * An insight that cannot become a monitor (a latency regression, a
   * cumulative counter) says why in place of the form: the insight page
   * already refuses those, so only a hand-made link lands here, and an empty
   * form would read as the prefill having silently failed.
   */
  /*
   * "Alert me when its share passes 25%" from the Profiler's function
   * panel: open on a Profiles monitor of the service whose Function Share
   * criteria raises an alert above the threshold, built with the project's
   * own statuses and severities (ProfileMonitorPrefill).
   */
  const preSeedFromProfileLink: (
    link: ProfileMonitorLink,
  ) => Promise<void> = async (link: ProfileMonitorLink): Promise<void> => {
    let seeds: LlmMonitorSeedIds = {
      operationalMonitorStatusId: null,
      unhealthyMonitorStatusId: null,
      rankedIncidentSeverityIds: [],
      rankedAlertSeverityIds: [],
    };

    try {
      seeds = await fetchLlmMonitorSeedIds();
    } catch {
      /*
       * Recoverable: the criteria come without the parts that need these
       * ids, and the form asks for them.
       */
    }

    const prefill: JSONObject | null = buildProfileMonitorPrefill({
      link,
      seeds,
    });

    if (prefill) {
      setInitialValues(prefill);
    }
  };

  /*
   * "Create alert" from an AI alert template (AI / LLM > Alerts): open on
   * the AI / LLM monitor the template describes, with criteria built from
   * the project's own statuses and severities. A link naming no template
   * says so in place of the form.
   */
  const preSeedFromLlmMonitorTemplate: (
    templateId: string,
  ) => Promise<void> = async (templateId: string): Promise<void> => {
    let seeds: LlmMonitorSeedIds = {
      operationalMonitorStatusId: null,
      unhealthyMonitorStatusId: null,
      rankedIncidentSeverityIds: [],
      rankedAlertSeverityIds: [],
    };

    try {
      seeds = await fetchLlmMonitorSeedIds();
    } catch {
      /*
       * Recoverable: the criteria come without the parts that need these
       * ids, and the form asks for them.
       */
    }

    const prefill: JSONObject | null = buildLlmMonitorPrefill({
      templateId: templateId,
      seeds: seeds,
    });

    if (!prefill) {
      setError(LLM_MONITOR_UNKNOWN_TEMPLATE_ERROR);
      return;
    }

    setInitialValues(prefill);
  };

  /*
   * "Create alert" from a network event (Network > Events, or one device's
   * Events page): open on the Logs monitor that counts the event - one
   * alert per device and per thing on it, resolved by the event that says
   * it is over - with criteria built from the project's own statuses and
   * severities. A link naming no alert says so in place of the form.
   *
   * From one device's page the link names the device, and the monitor is
   * for that device alone. The device is read for its name only; a device
   * that cannot be read still scopes the monitor, by its id.
   */
  const preSeedFromNetworkEventAlert: (
    alertId: string,
    networkDeviceId: string | null,
  ) => Promise<void> = async (
    alertId: string,
    networkDeviceId: string | null,
  ): Promise<void> => {
    if (networkDeviceId && !ObjectID.isValidUUID(networkDeviceId)) {
      setError(NETWORK_EVENT_UNKNOWN_ALERT_ERROR);
      return;
    }

    let seeds: NetworkEventMonitorSeedIds = {
      operationalMonitorStatusId: null,
      unhealthyMonitorStatusId: null,
      rankedIncidentSeverityIds: [],
      rankedAlertSeverityIds: [],
    };

    let device: NetworkEventMonitorDevice | null = networkDeviceId
      ? { id: networkDeviceId, name: "" }
      : null;

    const [seedsResult, deviceResult]: [
      PromiseSettledResult<NetworkEventMonitorSeedIds>,
      PromiseSettledResult<NetworkDevice | null>,
    ] = await Promise.allSettled([
      fetchLlmMonitorSeedIds(),
      networkDeviceId
        ? ModelAPI.getItem({
            modelType: NetworkDevice,
            id: new ObjectID(networkDeviceId),
            select: {
              name: true,
            },
          })
        : Promise.resolve(null),
    ]);

    /*
     * Both are recoverable: without the ids the criteria come without the
     * parts that need them, and the form asks for them; without the name
     * the monitor is named after its event alone.
     */
    if (seedsResult.status === "fulfilled") {
      seeds = seedsResult.value;
    }

    if (
      device &&
      deviceResult.status === "fulfilled" &&
      deviceResult.value?.name
    ) {
      device = { id: device.id, name: deviceResult.value.name };
    }

    const prefill: JSONObject | null = buildNetworkEventMonitorPrefill({
      alertId: alertId,
      device: device,
      seeds: seeds,
    });

    if (!prefill) {
      setError(NETWORK_EVENT_UNKNOWN_ALERT_ERROR);
      return;
    }

    setInitialValues(prefill);
  };

  const preSeedFromAIInsightLink: (
    aiInsightId: string,
  ) => Promise<void> = async (aiInsightId: string): Promise<void> => {
    /*
     * Messages go to ErrorMessage untranslated: it translates a string
     * message itself, and translationKey() is what lets the extractor
     * find them.
     */
    if (!ObjectID.isValidUUID(aiInsightId)) {
      setError(
        translationKey(
          "This link does not point to an insight. Open the insight again and choose Create Monitor.",
        ),
      );
      return;
    }

    let insight: AIInsight | null = null;

    try {
      insight = await ModelAPI.getItem<AIInsight>({
        modelType: AIInsight,
        id: new ObjectID(aiInsightId),
        select: AI_INSIGHT_MONITOR_SELECT,
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      return;
    }

    if (!insight) {
      setError(
        translationKey(
          "The insight this monitor was to be created from no longer exists.",
        ),
      );
      return;
    }

    const input: AIInsightMonitorInput = toAIInsightMonitorInput(insight);

    const metricShape: AIInsightMetricShape | null =
      input.insightType === AIInsightType.MetricDrift
        ? await fetchAIInsightMetricShape({
            metricName:
              input.metricName || input.evidence?.metricDrift?.metricName || "",
            primaryEntityId: input.evidence?.metricDrift?.primaryEntityId,
          })
        : null;

    // A service is watched by its id; a host or a cluster by its Inventory key.
    const entityKey: string | null =
      input.insightType === AIInsightType.ErrorLogSpike &&
      !input.telemetryServiceId
        ? await fetchAIInsightEntityKey(insight.resourceId)
        : null;

    const context: AIInsightMonitorContext = {
      metricShape: metricShape,
      entityKey: entityKey,
    };

    const blocker: string | null = getAIInsightMonitorBlocker(input, context);

    if (blocker) {
      setError(blocker);
      return;
    }

    let seeds: AIInsightMonitorSeedIds = {
      operationalMonitorStatusId: null,
      offlineMonitorStatusId: null,
      rankedIncidentSeverityIds: [],
      rankedAlertSeverityIds: [],
    };

    try {
      seeds = await fetchAIInsightMonitorSeedIds();
    } catch {
      /*
       * Recoverable: the criteria come without the parts that need these
       * ids, and the form asks for them.
       */
    }

    const prefill: JSONObject | null = buildAIInsightMonitorPrefill({
      insight: input,
      seeds: seeds,
      context: context,
    });

    if (prefill) {
      setInitialValues(prefill);
    }
  };

  /*
   * "Create Monitor" on a postmortem's action item (#6801): the monitor is
   * named after what the item asks for, and says where it comes from. What
   * it watches is the person's to pick - an action item is words, not a
   * check - so nothing else is filled in. Once it is created, the item names
   * it and is done (linkCreatedMonitorToActionItem).
   */
  const preSeedFromActionItem: (actionItemId: string) => Promise<void> = async (
    actionItemId: string,
  ): Promise<void> => {
    /*
     * Messages go to ErrorMessage untranslated: it translates a string
     * message itself, and translationKey() is what lets the extractor
     * find them.
     */
    if (!ObjectID.isValidUUID(actionItemId)) {
      setError(
        translationKey(
          "This link does not point to an action item. Open the incident's postmortem again and choose Create Monitor on the action item.",
        ),
      );
      return;
    }

    let item: IncidentPostmortemActionItem | null = null;

    try {
      item = await ModelAPI.getItem<IncidentPostmortemActionItem>({
        modelType: IncidentPostmortemActionItem,
        id: new ObjectID(actionItemId),
        select: {
          title: true,
          incident: {
            incidentNumber: true,
            incidentNumberWithPrefix: true,
          },
        },
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      return;
    }

    if (!item) {
      setError(
        translationKey(
          "The action item this monitor was to be created for no longer exists.",
        ),
      );
      return;
    }

    linkToActionItemId.current = new ObjectID(actionItemId);

    const incidentNumber: string =
      item.incident?.incidentNumberWithPrefix ||
      (item.incident?.incidentNumber !== undefined &&
      item.incident?.incidentNumber !== null
        ? `#${item.incident.incidentNumber.toString()}`
        : "");

    setInitialValues({
      name: getActionItemMonitorName(item.title || ""),
      description: incidentNumber
        ? translator.translateTemplate(
            "Created for the action item {{title}}, from the postmortem of incident {{incident}}.",
            { title: item.title || "", incident: incidentNumber },
          )
        : translator.translateTemplate(
            "Created for the action item {{title}}, from an incident's postmortem.",
            { title: item.title || "" },
          ),
    });
  };

  /*
   * "Create Monitor" on a host's Windows service or systemd unit page
   * (#10296): open on a Host monitor of that host that watches the service,
   * with criteria built from the project's own statuses and severities
   * (HostServiceMonitorPrefill). The host is read here - its host name is
   * what its metrics carry, its name what the monitor is called by - so the
   * link stays its id and the service's name.
   */
  const preSeedFromHostServiceLink: (
    link: HostServiceMonitorLink,
  ) => Promise<void> = async (link: HostServiceMonitorLink): Promise<void> => {
    const [hostResult, seedsResult]: [
      PromiseSettledResult<Host | null>,
      PromiseSettledResult<MonitorSeedIds>,
    ] = await Promise.allSettled([
      ModelAPI.getItem<Host>({
        modelType: Host,
        id: new ObjectID(link.hostId),
        select: {
          name: true,
          hostIdentifier: true,
        },
      }),
      fetchMonitorSeedIds(),
    ]);

    if (hostResult.status === "rejected") {
      setError(API.getFriendlyMessage(hostResult.reason));
      return;
    }

    const host: Host | null = hostResult.value;

    /*
     * Messages go to ErrorMessage untranslated: it translates a string
     * message itself, and translationKey() is what lets the extractor
     * find them.
     */
    if (!host?.hostIdentifier) {
      setError(HOST_SERVICE_MONITOR_HOST_GONE_ERROR);
      return;
    }

    const prefill: JSONObject | null = buildHostServiceMonitorPrefill({
      link: link,
      host: {
        id: link.hostId,
        hostIdentifier: host.hostIdentifier,
        name: host.name,
      },
      /*
       * Recoverable: without them the criteria come without the parts that
       * need these ids, and the form asks for them.
       */
      seeds:
        seedsResult.status === "fulfilled"
          ? seedsResult.value
          : EMPTY_MONITOR_SEED_IDS,
      // Its criteria's words in the reader's language (#6542).
      translator: translator,
    });

    if (!prefill) {
      setError(HOST_SERVICE_MONITOR_LINK_ERROR);
      return;
    }

    setInitialValues(prefill);
  };

  useEffect(() => {
    if (monitorTemplateId) {
      fetchMonitorTemplate(new ObjectID(monitorTemplateId));
      return;
    }

    const networkDeviceId: string | null =
      Navigation.getQueryStringByName("networkDeviceId");

    if (networkDeviceId) {
      setIsLoading(true);
      preSeedFromNetworkDeviceLink(networkDeviceId).finally(() => {
        /*
         * A monitor made from a device's page is that device's (issue
         * #9545): tied to it, so its pages list it and the duplicate check
         * counts it, whichever shape the link opened. Only for a reader the
         * form asks the device of: the server checks they may read it.
         */
        if (ObjectID.isValidUUID(networkDeviceId) && canReadMonitorDevice()) {
          setInitialValues((current: JSONObject): JSONObject => {
            return { ...current, networkDevice: networkDeviceId };
          });
        }

        setIsLoading(false);
      });
      return;
    }

    const rawMetricQueries: string | null = Navigation.getQueryStringByName(
      MetricExplorerUrlParam.MetricQueries,
    );

    if (rawMetricQueries) {
      /*
       * Gate the form on loading (like the template flow) so the
       * pre-seeded initial values — including the async-fetched default
       * monitor status — are in place before the form mounts.
       */
      setIsLoading(true);
      preSeedFromMetricExplorerLink(rawMetricQueries).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const rawPromQL: string | null = Navigation.getQueryStringByName("promQL");

    if (rawPromQL && rawPromQL.trim()) {
      setIsLoading(true);
      preSeedFromPromQLLink(rawPromQL).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const detectionRuleId: string | null =
      Navigation.getQueryStringByName("detectionRuleId");

    if (detectionRuleId) {
      setIsLoading(true);
      preSeedFromDetectionRuleLink(detectionRuleId).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const threatIntelFeedId: string | null =
      Navigation.getQueryStringByName("threatIntelFeedId");

    if (threatIntelFeedId) {
      setIsLoading(true);
      preSeedFromThreatIntelFeedLink(threatIntelFeedId).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const linkServiceIdParam: string | null = Navigation.getQueryStringByName(
      SERVICE_MONITOR_QUERY_PARAM,
    );

    if (linkServiceIdParam && ObjectID.isValidUUID(linkServiceIdParam.trim())) {
      const targetServiceId: ObjectID = new ObjectID(linkServiceIdParam.trim());
      linkToServiceId.current = targetServiceId;
      ModelAPI.getItem<Service>({
        modelType: Service,
        id: targetServiceId,
        select: { name: true },
      })
        .then((svc: Service | null) => {
          if (svc?.name) {
            setLinkedServiceName(svc.name);
          }
        })
        .catch(() => {
          // Best-effort banner label: linking by serviceId still runs on save.
        });
    }

    const aiInsightId: string | null = Navigation.getQueryStringByName(
      AI_INSIGHT_MONITOR_QUERY_PARAM,
    );

    if (aiInsightId) {
      setIsLoading(true);
      preSeedFromAIInsightLink(aiInsightId.trim()).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const llmMonitorTemplateId: string | null = Navigation.getQueryStringByName(
      LLM_MONITOR_TEMPLATE_QUERY_PARAM,
    );

    if (llmMonitorTemplateId) {
      setIsLoading(true);
      preSeedFromLlmMonitorTemplate(llmMonitorTemplateId.trim()).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const profileMonitorLink: ProfileMonitorLink | null =
      readProfileMonitorLink((name: string): string | null => {
        return Navigation.getQueryStringByName(name);
      });

    if (profileMonitorLink) {
      setIsLoading(true);
      preSeedFromProfileLink(profileMonitorLink).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    const networkEventAlertId: string | null = Navigation.getQueryStringByName(
      NETWORK_EVENT_ALERT_QUERY_PARAM,
    );

    if (networkEventAlertId) {
      setIsLoading(true);
      preSeedFromNetworkEventAlert(
        networkEventAlertId.trim(),
        Navigation.getQueryStringByName(
          NETWORK_EVENT_DEVICE_QUERY_PARAM,
        )?.trim() || null,
      ).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    /*
     * "Monitor this probe" from a probe's row or page: a Probe Status
     * monitor, named after the probe. Its step form starts watching that
     * probe (it reads the same parameter).
     */
    const watchProbeId: string | null = Navigation.getQueryStringByName(
      WATCH_PROBE_QUERY_PARAM,
    );

    if (watchProbeId && watchProbeId.trim()) {
      setIsLoading(true);
      preSeedFromWatchProbeLink(watchProbeId.trim()).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    // "Create Monitor" on a postmortem's action item: its name, and where it comes from.
    const actionItemId: string | null = Navigation.getQueryStringByName(
      ACTION_ITEM_MONITOR_QUERY_PARAM,
    );

    if (actionItemId && actionItemId.trim()) {
      setIsLoading(true);
      preSeedFromActionItem(actionItemId.trim()).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    // "Create Monitor" on a host's Windows service or systemd unit page.
    const readParam: (name: string) => string | null = (
      name: string,
    ): string | null => {
      return Navigation.getQueryStringByName(name);
    };

    if (isHostServiceMonitorAddress(readParam)) {
      const hostServiceLink: HostServiceMonitorLink | null =
        readHostServiceMonitorLink(readParam);

      if (!hostServiceLink) {
        setError(HOST_SERVICE_MONITOR_LINK_ERROR);
        return;
      }

      setIsLoading(true);
      preSeedFromHostServiceLink(hostServiceLink).finally(() => {
        setIsLoading(false);
      });
      return;
    }

    /*
     * "Create Monitor" on a network site's Monitors page (issue #22009): the
     * monitor is at that site already. Only for a reader the form asks the
     * site of: the server checks they may read it.
     */
    const siteId: string =
      Navigation.getQueryStringByName(MONITOR_SITE_QUERY_PARAM)?.trim() || "";

    if (ObjectID.isValidUUID(siteId) && canReadMonitorSite()) {
      setInitialValues((current: JSONObject): JSONObject => {
        return { ...current, site: siteId };
      });
      return;
    }

    /*
     * Weakest prefill, so it goes last: preselect the monitor type alone.
     * Synchronous — with no monitorSteps in the initial values the steps
     * form bootstraps itself and auto-fills the operational status, so
     * nothing needs fetching and no loading gate is needed.
     */
    const monitorTypeParam: string | null =
      Navigation.getQueryStringByName("monitorType");

    if (
      monitorTypeParam &&
      Object.values(MonitorType).includes(monitorTypeParam as MonitorType)
    ) {
      /*
       * "Create monitor" from the logs or traces explorer, or an
       * exception's page: the criteria step starts watching what it showed
       * (TelemetryMonitorLink, read by MonitorSteps when it seeds).
       */
      if (isTelemetryMonitorLinkType(monitorTypeParam)) {
        const linkQuery: TelemetryMonitorLinkQuery | null =
          readTelemetryMonitorLinkQuery(
            Navigation.getQueryStringByName(TELEMETRY_MONITOR_QUERY_PARAM),
          );

        setSeedQuery(
          linkQuery
            ? {
                monitorType: monitorTypeParam as MonitorType,
                query: linkQuery,
              }
            : undefined,
        );
      }

      setInitialValues({
        monitorType: monitorTypeParam as MonitorType,
      });
    }
  }, []);

  /*
   * The second half of "Create Monitor" on an action item: the item names
   * the monitor and is done - its incident's feed says both - and the
   * person lands on the new monitor, as any monitor created here does.
   *
   * ModelForm does not await onSuccess, so this must never reject. The
   * monitor exists either way: a link that fails is said in place of the
   * form, with where to finish it by hand.
   */
  const linkCreatedMonitorToActionItem: (data: {
    actionItemId: ObjectID;
    createdMonitor: Monitor;
  }) => Promise<void> = async (data: {
    actionItemId: ObjectID;
    createdMonitor: Monitor;
  }): Promise<void> => {
    setIsBinding(true);

    try {
      if (!data.createdMonitor.id) {
        throw new BadDataException(
          "The server did not say which monitor it created. Find it under Monitors.",
        );
      }

      await ModelAPI.updateById<IncidentPostmortemActionItem>({
        modelType: IncidentPostmortemActionItem,
        id: data.actionItemId,
        data: {
          monitorId: data.createdMonitor.id,
          status: PostmortemActionItemStatus.Done,
        },
      });

      Navigation.navigate(
        RouteUtil.populateRouteParams(RouteMap[PageMap.MONITOR_VIEW] as Route, {
          modelId: data.createdMonitor.id,
        }),
      );
    } catch (err) {
      setIsBinding(false);
      setError(
        translator.translateTemplate(
          "The monitor was created, but its action item was not marked done. {{error}} Mark it done on the incident's postmortem.",
          { error: errorInSentence(API.getFriendlyMessage(err)) },
        ),
      );
    }
  };

  /*
   * The second half of the monitor-backed deep link: point the device at the
   * monitor the form just created. Binding re-stamps the device with the
   * monitor's current status through NetworkDeviceService.onUpdateSuccess,
   * so its pill resolves on the next render instead of waiting for the
   * monitor's next status CHANGE (OneUptime/oneuptime#3392) — which is why
   * the operator lands on the DEVICE, where that result is visible, rather
   * than on the monitor.
   *
   * ModelForm does not await onSuccess, so this must never reject: a bind
   * that fails is reported here, in place of the form. The monitor exists
   * either way and is deliberately NOT deleted — unlike the bulk action's
   * cleanup, the operator just reviewed and saved this one on purpose — so
   * the message says where to finish the binding by hand.
   */
  const bindCreatedMonitorToDevice: (data: {
    deviceId: ObjectID;
    createdMonitor: Monitor;
  }) => Promise<void> = async (data: {
    deviceId: ObjectID;
    createdMonitor: Monitor;
  }): Promise<void> => {
    setIsBinding(true);

    try {
      if (!data.createdMonitor.id) {
        throw new BadDataException(
          "the server did not return the new monitor's id",
        );
      }

      await bindMonitorToDevice({
        deviceId: data.deviceId,
        monitorId: data.createdMonitor.id,
      });

      Navigation.navigate(
        RouteUtil.populateRouteParams(
          RouteMap[PageMap.NETWORK_DEVICE_VIEW] as Route,
          {
            modelId: data.deviceId,
          },
        ),
      );
    } catch (err) {
      setIsBinding(false);
      setError(
        `The monitor was created but could not be bound to the device: ${API.getFriendlyMessage(
          err,
        )}. Bind it under the device's Settings → Monitor.`,
      );
    }
  };

  const fetchMonitorTemplate: (id: ObjectID) => Promise<void> = async (
    id: ObjectID,
  ): Promise<void> => {
    setError("");
    setIsLoading(true);

    try {
      const template: MonitorTemplate | null =
        await ModelAPI.getItem<MonitorTemplate>({
          modelType: MonitorTemplate,
          id: id,
          select: {
            monitorName: true,
            monitorDescription: true,
            monitorType: true,
            monitorSteps: true,
            monitoringInterval: true,
            customFields: true,
            // An archived label is not prefilled: nobody adds it to anything.
            labels: { _id: true, isArchived: true },
          },
        });

      if (template) {
        templateCustomFields.current = template.customFields || null;

        const templateJSON: JSONObject = BaseModel.toJSONObject(
          template,
          MonitorTemplate,
        );

        const values: JSONObject = {
          ...templateJSON,
          name: template.monitorName,
          description: template.monitorDescription,
          monitorType: template.monitorType,
          monitorSteps: templateJSON["monitorSteps"],
          monitoringInterval: template.monitoringInterval,
          labels: ArchivedValuePicker.getLiveValues(template.labels || []).map(
            (label: Label) => {
              return label.id!.toString();
            },
          ),
        };

        setInitialValues(values);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  /*
   * Which probes the form opens with. A monitor-backed device's own probe
   * beats the project defaults — it is the one that can reach the device —
   * but it is pinned only when the probe list actually loaded it: BasicForm
   * drops any initial value that is not among the options, and an explicit
   * empty selection is honoured by the server as "attach no probes" — a
   * monitor nothing evaluates (see probeMiscDataProps in
   * Components/NetworkDevice/PingMonitorProvisioning.ts). With no usable pin
   * the defaults apply, and with no defaults either no selection is
   * submitted: null here means "submit no selection", which the server
   * treats as "use the defaults", exactly as when the probe list could not
   * be loaded.
   */
  const pinnedDeviceProbes: Array<string> | null =
    deviceProbeIds &&
    deviceProbeIds.every((probeId: string): boolean => {
      return probeOptions.some((option: DropdownOption): boolean => {
        return option.value === probeId;
      });
    })
      ? deviceProbeIds
      : null;

  const seededProbes: Array<string> | null =
    pinnedDeviceProbes ?? defaultProbeIds;

  return (
    <Fragment>
      {/*
       * At the plan's limit on active monitors, said first, before the form
       * is filled in: the server refuses every one but a Manual monitor.
       * Above the Free plan's pricing card, which fills a phone's screen
       * with the price of a monitor that cannot be added.
       */}
      <ActiveMonitorLimitNotice
        showWhen={ActiveMonitorLimitNoticeShowWhen.AtOrOverLimit}
      />
      {/*
       * Every monitor type except Manual is metered as an active monitor, so
       * a Free plan project is told the rate before it picks a type.
       */}
      <MonitorPayAsYouGoCard />
      <Card
        title="Create New Monitor"
        /*
         * Who is told is the first thing someone new asks of a monitor.
         * Its default criteria open an incident when it goes down (an alert
         * for a few types). Who that tells depends on the project - its
         * owners, owner rules and on-call rules - so the Criteria step says
         * it for this monitor (#7055), rather than this card guessing "the
         * Project Owners" in a project whose rules page somebody. A server
         * that cannot send email yet says so instead, with who can set it
         * up (Utils/ServerEmail).
         */
        description={
          cannotSendEmail(serverEmail)
            ? serverEmail.isMasterAdmin
              ? SERVER_EMAIL_COPY.createMonitorDescriptionForAdmin
              : SERVER_EMAIL_COPY.createMonitorDescription
            : "Pick what to monitor and give it a name. Everything else starts with defaults you can change. When something goes wrong, OneUptime opens an incident or alert, and the next step shows who is told."
        }
        className="mb-10"
      >
        <div>
          {linkedServiceName && (
            <div
              className="mb-4 rounded-md border border-indigo-200 bg-indigo-50 px-4 py-3 text-sm text-indigo-800"
              data-testid="monitor-create-linked-service-banner"
            >
              {translator.translateTemplate(
                "This monitor will be automatically linked to {{serviceName}}.",
                { serviceName: linkedServiceName },
              )}
            </div>
          )}
          {(isLoading || isLoadingProbes || isBinding) && (
            <DetailListSkeleton fields={4} columns={1} />
          )}
          {error && <ErrorMessage message={error} />}
          {!isLoading && !isLoadingProbes && !isBinding && !error && (
            <ModelForm<Monitor>
              modelType={Monitor}
              name="Create New Monitor"
              id="create-monitor-form"
              initialValues={
                /*
                 * The form reads initialValues once, on mount - which is why
                 * the render above waits for the probe list.
                 */
                withDefaultMonitoringInterval(
                  /*
                   * The address a template's or a link's steps hold, or
                   * the one a link asked for, on the first step (#7463).
                   */
                  withMonitorAddressValues({
                    values: seededProbes
                      ? { ...initialValues, probes: seededProbes }
                      : initialValues,
                    linkSeed: seedStep,
                  }),
                )
              }
              fields={[
                /*
                 * What to monitor comes first: the name, and everything the
                 * next steps ask, follow from it. The six common types are
                 * on screen as compact rows, the rest one search or one
                 * "More monitor types" away, and a picked type shrinks to
                 * one line with a Change button (MonitorTypeFormField).
                 */
                getMonitorTypeFormField<Monitor>({
                  stepId: "monitor-info",
                  /*
                   * Website or API picked: the guided setup does the whole
                   * job - who is told and a test page too - on one page
                   * (#7054). Offered on a plain Create Monitor only.
                   */
                  getFooterElement: (
                    monitorType: MonitorType | undefined,
                  ): ReactElement => {
                    return (
                      <WebsiteDownSetupOffer
                        monitorType={monitorType}
                        isOffered={isPlainCreate}
                      />
                    );
                  },
                }),
                /*
                 * Where it is, for a type whose check is of one address -
                 * a website's URL, a host, a port - asked first, with the
                 * type, before the name it fills in (#7463). It was asked
                 * on the next step, under a heading of criteria.
                 */
                ...getMonitorAddressFormFields({ stepId: "monitor-info" }),
                {
                  field: {
                    name: true,
                  },
                  title: "Name",
                  stepId: "monitor-info",
                  fieldType: FormFieldSchemaType.Text,
                  required: true,
                  description:
                    "A name your team will recognize. It is used in alerts and incident titles.",
                  placeholder: "Monitor Name",
                  validation: {
                    minLength: 2,
                  },
                },
                {
                  field: {
                    description: true,
                  },
                  stepId: "monitor-info",
                  title: "Description",
                  description:
                    "Anything your team should know about this monitor.",
                  fieldType: FormFieldSchemaType.LongText,
                  required: false,
                  placeholder: "Description",
                  collapsibleSection: MONITOR_INFO_MORE_FIELDS,
                },
                /*
                 * Labels are folded under More fields at the end of Monitor
                 * Info rather than walked as a last step of their own: the
                 * one step every monitor type shows, Manual included. A
                 * template's labels fill it in, and the section then says
                 * "Configured".
                 */
                getLabelsFormField<Monitor>({
                  stepId: "monitor-info",
                  collapsibleSection: MONITOR_INFO_MORE_FIELDS,
                }),
                /*
                 * The network device the monitor checks (issue #9545), for a
                 * kind that checks a host: what lists it on the device's
                 * pages and keeps an import from giving the device a second
                 * one like it. Folded, as most monitors check no device;
                 * opened from a device's page it is that device already, and
                 * left empty the server ties the monitor to the one device
                 * at its address, when only one is there.
                 */
                ...(canReadMonitorDevice()
                  ? [
                      getMonitorNetworkDeviceFormField({
                        stepId: "monitor-info",
                        placeholder: "The one device at this address",
                        collapsibleSection: MONITOR_INFO_MORE_FIELDS,
                        showIf: (values: FormValues<Monitor>): boolean => {
                          return isDeviceTargetMonitorType(
                            values.monitorType as MonitorType | undefined,
                          );
                        },
                      }),
                    ]
                  : []),
                /*
                 * The network site it is at (issue #22009), for a monitor of
                 * any type: its status counts toward the site's health.
                 * Folded, as most monitors are at no site, and only in a
                 * project that uses Network; opened from a site's page it is
                 * there, and is that site already.
                 */
                ...(isSiteOffered || Boolean(initialValues["site"])
                  ? [
                      getMonitorSiteFormField({
                        stepId: "monitor-info",
                        collapsibleSection: MONITOR_INFO_MORE_FIELDS,
                      }),
                    ]
                  : []),
                {
                  field: {
                    monitorSteps: true,
                  },
                  stepId: "criteria",
                  styleType: FormFieldStyleType.Heading,
                  title: "Monitor Details",
                  description:
                    "What to check, and what counts as a problem. The criteria start with defaults that suit most monitors.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  required: true,
                  customValidation: (values: FormValues<Monitor>) => {
                    const error: string | null =
                      MonitorStepsType.getValidationError(
                        values.monitorSteps as
                          | MonitorStepsType
                          | null
                          | undefined,
                        values.monitorType as MonitorType,
                      );

                    return error;
                  },
                  getCustomElement: (
                    value: FormValues<Monitor>,
                    props: CustomElementProps,
                  ) => {
                    /*
                     * The address asked with the type, in the steps as
                     * they are drawn - read for the type picked last - or
                     * in the steps the criteria are first seeded with.
                     */
                    const address: { address: string; port: string } =
                      getMonitorAddressValues(value as JSONObject);
                    const stepsWithAddress: MonitorStepsType | undefined =
                      withMonitorAddress({
                        monitorSteps: props.initialValue,
                        monitorType: value.monitorType as MonitorType,
                        address: address.address,
                        port: address.port,
                      });

                    return (
                      <>
                        <MonitorSteps
                          {...props}
                          initialValue={stepsWithAddress || props.initialValue}
                          isAddressAskedFirst={hasMonitorAddress(
                            value.monitorType as MonitorType,
                          )}
                          monitorType={value.monitorType || MonitorType.Manual}
                          monitorName={value.name || ""}
                          /*
                           * A new monitor's criteria are defaults that suit
                           * most monitors: each starts folded to its one-line
                           * summary, so the step opens on what to check.
                           */
                          foldDefaultCriteria={true}
                          seedQuery={seedQuery}
                          seedStep={getMonitorAddressSeed({
                            monitorType: value.monitorType as MonitorType,
                            address: address.address,
                            port: address.port,
                            linkSeed: seedStep,
                          })}
                          /*
                           * Not a template's monitor: criteria nobody has
                           * worked on follow the monitor type picked, and a
                           * telemetry monitor offers its recipes - also
                           * after a walk back to What to Monitor, and for a
                           * metric chart's Create monitor.
                           */
                          isCreating={!monitorTemplateId}
                          /*
                           * Test Monitor starts on a probe the form has
                           * picked (#7985) - the defaults until Probes &
                           * Interval changes them - and what would follow
                           * its result is read for the labels it holds.
                           */
                          testProbeIds={toProbeIds(
                            (value as JSONObject)["probes"],
                          )}
                          monitorLabels={
                            value.labels as Array<unknown> | undefined
                          }
                        />
                        {/*
                         * Who these criteria would tell, before the monitor
                         * exists (#7055): the resolver a saved monitor's
                         * overview reads, on the monitor this form holds.
                         */}
                        <MonitorDraftWhoIsTold
                          monitorType={value.monitorType as MonitorType}
                          name={value.name as string | undefined}
                          description={value.description as string | undefined}
                          monitorSteps={
                            value.monitorSteps as MonitorStepsType | undefined
                          }
                          labels={value.labels as Array<unknown> | undefined}
                        />
                      </>
                    );
                  },
                },
                {
                  /*
                   * Not a Monitor column - the selection is carried to the
                   * server in miscDataProps and turned into MonitorProbe rows
                   * by MonitorService.onCreateSuccess. overrideField keeps it
                   * out of the Monitor payload; showEvenIfPermissionDoesNotExist
                   * is required because Monitor has no "probes" column to
                   * derive field permissions from.
                   */
                  overrideField: {
                    probes: true,
                  },
                  overrideFieldKey: "probes",
                  showEvenIfPermissionDoesNotExist: true,
                  stepId: "monitoring-interval",
                  title: "Probes",
                  /*
                   * It used to say an empty selection meant "use the
                   * defaults". It does not: an explicit empty selection
                   * reaches the server as "attach no probes", and nothing
                   * ever checks that monitor.
                   */
                  description:
                    "Probes are the machines that run this monitor's checks. Your project's default probes start selected. A monitor with no probes is never checked.",
                  glossaryTerm: GlossaryTerm.Probe,
                  fieldType: FormFieldSchemaType.MultiSelectDropdown,
                  /*
                   * So the form will not create a monitor that is never
                   * checked: a project whose default set is empty (global
                   * probes turned off for new monitors, no probe of its own
                   * picked for them), or a picker someone cleared, has to
                   * name one first. Only while there are probes to pick
                   * (showIf), and only on this step, which the types no
                   * probe checks (Manual, Incoming Request, ...) never show.
                   */
                  required: true,
                  placeholder: "Select Probes",
                  dropdownOptions: probeOptions,
                  showIf: () => {
                    // Nothing to choose from - keep the step uncluttered.
                    return probeOptions.length > 0;
                  },
                  /*
                   * A picked probe too old for what the monitor's steps
                   * need - a one-time code (#9759), or a request body that
                   * is a JSON array, a single value or text (#10788) - is
                   * named under the picker.
                   */
                  getFooterElement: (
                    values: FormValues<Monitor>,
                  ): ReactElement => {
                    return (
                      <ProbesTooOldWarning
                        monitorSteps={
                          values.monitorSteps as MonitorStepsType | undefined
                        }
                        monitorType={values.monitorType as MonitorType}
                        probeIds={toProbeIds((values as JSONObject)["probes"])}
                      />
                    );
                  },
                },
                {
                  field: {
                    monitoringInterval: true,
                  },
                  stepId: "monitoring-interval",
                  title: "Monitoring Interval",
                  /*
                   * The column's own help is written for the API ("a 5-field
                   * cron expression"); this field is a list of intervals.
                   */
                  description:
                    "How often to check. Every 5 minutes suits most monitors.",
                  fieldType: FormFieldSchemaType.Dropdown,
                  required: true,
                  /*
                   * What the type is offered: no 1 or 2 minutes for
                   * Synthetic, Custom Code and SSL monitors. A new monitor
                   * keeps no interval its type is not offered, so nothing is
                   * passed as current here.
                   */
                  fetchDropdownOptions: (item: FormValues<Monitor>) => {
                    return Promise.resolve(
                      getMonitoringIntervalOptions({
                        monitorType: item?.monitorType as
                          | MonitorType
                          | undefined,
                      }),
                    );
                  },

                  placeholder: "Select Monitoring Interval",
                },
              ]}
              steps={[
                {
                  title: "What to Monitor",
                  id: "monitor-info",
                  /*
                   * Named for what it holds (#7463): what to monitor - the
                   * type, where it is and a name. It was "Monitor Info",
                   * and the address was asked on the next step, named for
                   * the criteria that follow it there.
                   */
                },
                {
                  title: "Criteria",
                  id: "criteria",
                  showIf: (values: FormValues<Monitor>) => {
                    return values.monitorType !== MonitorType.Manual;
                  },
                },
                {
                  /*
                   * Probes live on this step rather than a step of their own:
                   * doesMonitorTypeHaveInterval is isProbableMonitor, so this
                   * step already appears for exactly the monitor types that
                   * are watched by probes.
                   */
                  title: "Probes & Interval",
                  id: "monitoring-interval",
                  showIf: (values: FormValues<Monitor>) => {
                    return MonitorTypeHelper.doesMonitorTypeHaveInterval(
                      values.monitorType as MonitorType,
                    );
                  },
                },
              ]}
              onBeforeCreate={async (
                item: Monitor,
                _miscDataProps: JSONObject,
                formValues: JSONObject,
              ): Promise<Monitor> => {
                /*
                 * The address asked with the type, as it reads for the
                 * type created: the steps are not drawn again after a walk
                 * back to What to Monitor.
                 */
                const address: { address: string; port: string } =
                  getMonitorAddressValues(formValues || {});
                const stepsWithAddress: MonitorStepsType | undefined =
                  withMonitorAddress({
                    monitorSteps: item.monitorSteps,
                    monitorType: item.monitorType,
                    address: address.address,
                    port: address.port,
                  });

                if (stepsWithAddress && address.address.trim()) {
                  item.monitorSteps = stepsWithAddress;
                }

                if (
                  shouldDropDefaultMonitoringInterval({
                    monitorType: item.monitorType,
                    isIntervalPrefilled: Object.prototype.hasOwnProperty.call(
                      initialValues,
                      "monitoringInterval",
                    ),
                  })
                ) {
                  delete item.monitoringInterval;
                }
                if (monitorTemplateId) {
                  item.monitorTemplateId = new ObjectID(monitorTemplateId);
                }
                if (templateCustomFields.current) {
                  item.customFields = MonitorTemplateCustomFieldUtil.clone(
                    templateCustomFields.current,
                  );
                }
                if (linkToServiceId.current) {
                  const targetId: string = linkToServiceId.current.toString();
                  const existingServices: Array<Service> = item.services || [];
                  const alreadyLinked: boolean = existingServices.some(
                    (svc: Service): boolean => {
                      return (
                        (svc.id?.toString() || svc._id?.toString() || "") ===
                        targetId
                      );
                    },
                  );
                  if (!alreadyLinked) {
                    const linkedService: Service = new Service();
                    linkedService.id = linkToServiceId.current;
                    item.services = [...existingServices, linkedService];
                  }
                }
                return item;
              }}
              onSuccess={(createdItem: Monitor) => {
                UiAnalytics.captureRevenueEvent(
                  RevenueEventName.MonitorCreated,
                  {
                    funnel_stage: RevenueFunnelStage.Activation,
                    project_id:
                      ProjectUtil.getCurrentProjectId()?.toString() || "",
                    monitor_id: createdItem.id?.toString() || "",
                    monitor_type: createdItem.monitorType || "",
                  },
                );

                const actionItemToLink: ObjectID | null =
                  linkToActionItemId.current;

                if (actionItemToLink) {
                  // Not awaited, as the device's bind; the helper reports its own failure.
                  linkCreatedMonitorToActionItem({
                    actionItemId: actionItemToLink,
                    createdMonitor: createdItem,
                  }).catch(() => {
                    // Unreachable: the helper catches everything it does.
                  });
                  return;
                }

                const deviceToBind: ObjectID | null =
                  bindToNetworkDeviceId.current;

                if (deviceToBind) {
                  /*
                   * Not awaited — ModelForm does not await onSuccess — and
                   * the helper reports its own failure, so there is nothing
                   * for a rejection handler to do.
                   */
                  bindCreatedMonitorToDevice({
                    deviceId: deviceToBind,
                    createdMonitor: createdItem,
                  }).catch(() => {
                    // Unreachable: the helper catches everything it does.
                  });
                  return;
                }

                Navigation.navigate(
                  RouteUtil.populateRouteParams(
                    RouteUtil.populateRouteParams(
                      RouteMap[PageMap.MONITOR_VIEW] as Route,
                      {
                        modelId: createdItem._id,
                      },
                    ),
                  ),
                );
              }}
              submitButtonText={"Create Monitor"}
              formType={FormType.Create}
            />
          )}
        </div>
      </Card>
    </Fragment>
  );
};

export default MonitorCreate;
