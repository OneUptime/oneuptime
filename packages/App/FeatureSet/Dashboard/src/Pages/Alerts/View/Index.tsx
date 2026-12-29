import ChangeAlertState from "../../../Components/Alert/ChangeState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import { RecordLabels } from "Common/Utils/StateLabels";
import { StateListType } from "Common/Utils/StateOrder";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import LabelsElement from "Common/UI/Components/Label/Labels";
import OnCallDutyPoliciesView from "../../../Components/OnCallPolicy/OnCallPolicies";
import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { translationKey } from "Common/Types/Translator";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { DetailStyle } from "Common/UI/Components/Detail/Detail";
import FieldType from "Common/UI/Components/Types/FieldType";
import BaseAPI from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import ProjectUtil from "Common/UI/Utils/Project";
import AlertStateUtil from "../../../Utils/AlertState";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import TelemetryType from "Common/Types/Telemetry/TelemetryType";
import JSONFunctions from "Common/Types/JSONFunctions";
import MonitorElement from "../../../Components/Monitor/Monitor";
import AffectedResourcesDisplay from "../../../Components/AffectedResources/AffectedResourcesDisplay";
import { hasConcreteAffectedResources } from "../../../Components/AffectedResources/AffectedResourceNames";
import AffectedResourcesPicker, {
  isAffectedResourcesPayload,
} from "../../../Components/AffectedResources/AffectedResourcesPicker";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Host from "Common/Models/DatabaseModels/Host";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import Service from "Common/Models/DatabaseModels/Service";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import AlertEpisodeElement from "../../../Components/AlertEpisode/AlertEpisode";
import { TelemetryQuery } from "Common/Types/Telemetry/TelemetryQuery";
import EventMetricInvestigationPanel from "../../../Components/Telemetry/EventMetricInvestigationPanel";
import { EventMetricSubject } from "../../../Utils/EventMetricInvestigation";
import MetricSeriesScope from "Common/Utils/Metrics/MetricSeriesScope";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import { getUnsetText } from "../../../Components/Dashboard/Components/DashboardWidgetFallbackWords";
import TelemetryQueryTimeRange from "Common/Utils/Telemetry/TelemetryQueryTimeRange";
import TelemetrySnapshotPanel from "../../../Components/Telemetry/TelemetrySnapshotPanel";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import IconProp from "Common/Types/Icon/IconProp";
import AlertFeedElement from "../../../Components/Alert/AlertFeed";
import InvestigationPanel, {
  InvestigationConversationSlot,
} from "../../../Components/AI/InvestigationPanel";
import InvestigationHeaderReader from "../../../Components/AI/InvestigationHeaderReader";
import InvestigationConversation from "../../../Components/AI/InvestigationConversation/InvestigationConversation";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import EventOverviewSkeleton from "../../../Components/EventView/EventOverviewSkeleton";
import {
  EventPanelAction,
  EventStatusFact,
} from "../../../Components/EventView/EventStatusPanel";
import EventVideoCallsCard from "../../../Components/VideoCall/EventVideoCallsCard";
import WhoWasToldCard from "../../../Components/WhoWasTold/WhoWasToldCard";
import { OnCallTestPageRecordKind } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import useEventVideoCalls, {
  EventVideoCallsState,
  VideoCallEventKind,
} from "../../../Components/VideoCall/useEventVideoCalls";
import { getJoinVideoCallAction } from "../../../Components/VideoCall/JoinVideoCallAction";
import useRecordChannelLinks, {
  getOpenInChatActions,
} from "../../../Components/Workspace/useRecordChannelLinks";
import usePassOnPage, {
  PassOnPageControls,
} from "../../../Components/OnCallPolicy/PassOn/usePassOnPage";
import { OnCallPageRecordType } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import RecordChannelMembersCard from "../../../Components/Workspace/RecordChannelMembersCard";
import FormFollowUpRecordCard from "../../../Components/FormBuilder/FollowUp/FormFollowUpRecordCard";
import FormTargetType from "Common/Types/Form/FormTargetType";
import {
  WorkspaceChannelLink,
  WorkspaceChannelRecordType,
} from "Common/Types/Workspace/WorkspaceChannelLink";
import EntityRunbooks from "../../../Components/Runbook/EntityRunbooks";
import MountWhenTabOpened from "Common/UI/Components/Tabs/MountWhenTabOpened";
import { AFFECTED_RESOURCES_PLACE_ID } from "../../../Components/AutoRemediation/RemediationDecisionLines";
import { REVEAL_PAGE_PLACE_EVENT } from "../../../Components/AutoRemediation/RemediationDecisionList";
import { scrollToAIInvestigationPanel } from "../../../Components/AI/AIInvestigationStatus";
import {
  bringPageAnchorIntoView,
  markPageAnchorLanded,
} from "Common/UI/Utils/PageAnchor";
import AlertAffectedResources from "./AffectedResources";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import useFeedNoteComposer, {
  FeedNoteComposerControls,
} from "../../../Components/EventNotes/useFeedNoteComposer";
import { getAlertPrivateNoteKind } from "../../../Components/EventNotes/NoteKinds/AlertNoteKinds";
import DataAlertLineage from "../../../Components/DataObservability/DataAlertLineage";
import MonitorSummarySnapshotCard from "../../../Components/Monitor/MonitorSummarySnapshotCard";
import {
  EventStanding,
  EventStateTimelineDate,
  getEventEndDateForCurrentState,
  getEventStanding,
} from "../../../Utils/EventDuration";
import {
  EventResponseTimes,
  EventStartedByInput,
  getAcknowledgedAfterPagingText,
  getEventResponseTimes,
  getEventStartedByText,
  getImpactBeforeStartText,
  getTimeToStateText,
} from "../../../Utils/EventOverview";
import EventStartTileValue from "../../../Components/EventView/EventStartTileValue";
import EventFactLinks from "../../../Components/EventView/EventFactLinks";
import EventWhatHappenedCard from "../../../Components/EventView/EventWhatHappenedCard";
import { getOwnersFact } from "../../../Components/EventView/EventPeopleFacts";
import { OwnersChange } from "../../../Components/Owners/AddOwners";
import useEventOwners, {
  EventOwnersState,
} from "../../../Components/EventView/useEventOwners";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import OverviewCustomFields from "../../../Components/CustomFields/OverviewCustomFields";
import EventMeasurementsCard from "../../../Components/Measurement/EventMeasurementsCard";
import {
  ALERT_EVENT_MEASUREMENTS,
  getEventMeasurementRefreshKey,
} from "../../../Utils/Measurement/EventMeasurements";
import AlertCustomField from "Common/Models/DatabaseModels/AlertCustomField";
import AIRunHumanVerdict from "Common/Types/AI/AIRunHumanVerdict";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

// What the alert's state gate asks about: a row of its state timeline.
const PRIVATE_RECORD_STATE_TIMELINE: AlertStateTimeline =
  new AlertStateTimeline();

interface AIInvestigationStatusState {
  subjectId: string;
  status: AIRunStatus | null;
}

interface AIInvestigationSummaryState {
  subjectId: string;
  summary: string | null;
}

interface AIInvestigationVerdictState {
  subjectId: string;
  verdict: AIRunHumanVerdict | null;
}

/*
 * A value that belongs to one alert. The page stays mounted when the reader
 * moves to another alert on the same route, so anything a card reported is
 * stamped with the alert it was reported for and read only while that is
 * still the alert on screen.
 */
interface SubjectValue<T> {
  subjectId: string;
  value: T;
}

interface FetchDataOptions {
  /*
   * A refresh after an action or an edit. The page is already on screen, so
   * it stays mounted and a failure is reported inline instead of replacing
   * everything with an error.
   */
  isBackgroundRefresh: boolean;
}

/*
 * The Alert Details card's Edit asks for the title and the severity, and
 * folds the labels and Private Alert under Advanced, in the order Create
 * Alert folds them. Three rows, so no steps.
 */
const advancedSection: FormFieldCollapsibleSection<Alert> =
  getAdvancedFormSection<Alert>();

const AlertView: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * What the reader holds on this alert when it is private: its state is
   * changed only with the permissions of the teams that own it
   * (PrivateRecordScope), and the conversation's request to acknowledge it
   * follows its state buttons.
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_STATE_TIMELINE);
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const modelIdString: string = modelId.toString();

  const [alertStateTimeline, setAlertStateTimeline] = useState<
    AlertStateTimeline[]
  >([]);
  const [alertStates, setAlertStates] = useState<AlertState[]>([]);
  // Its labels: the header offers no state that is only for others (#13775).
  const [alertLabels, setAlertLabels] = useState<RecordLabels>(undefined);

  // A failed FIRST load, which replaces the page.
  const [error, setError] = useState<string>("");
  // A failed background refresh, shown above the still-mounted page.
  const [refreshError, setRefreshError] = useState<string>("");
  /*
   * Which alert the page-level state below was loaded for (or failed to load
   * for). Until it is the alert in the URL, the page renders only the
   * skeleton. This is decided at render time, not reset in an effect: the
   * page stays mounted when the reader follows a link to another alert, and
   * an effect runs only after a render that would already have handed every
   * card the new id over the previous alert's header, and fired all of their
   * requests before unmounting them again. Refreshes never clear it.
   */
  const [loadedModelId, setLoadedModelId] = useState<string | null>(null);
  /*
   * Bumped by every fetch and on unmount. A response only lands while no
   * newer fetch has started, so two overlapping refreshes can never leave the
   * older data on screen.
   */
  const fetchGenerationRef: React.MutableRefObject<number> = useRef<number>(0);
  /*
   * The alert the page is on now. A callback from a card rendered for the
   * previous alert can still fire after the switch (a save or a state change
   * that lands late); its refresh must not cancel this alert's load.
   */
  const currentModelIdRef: React.MutableRefObject<string> =
    useRef<string>(modelIdString);

  /*
   * The queries a grouped metric monitor's alert was narrowed from, for the
   * line that says to what. Null when its snapshot holds no metric view.
   */
  const [seriesScopeQueries, setSeriesScopeQueries] =
    useState<Array<MetricQueryConfigData> | null>(null);
  // The raw series labels, handed to the affected resource card below.
  const [seriesLabels, setSeriesLabels] = useState<JSONObject | null>(null);

  /*
   * "host.name = prod-01" when a grouped metric monitor opened this alert
   * for one series. Empty for whole-monitor alerts. Said as the page is
   * drawn, in the reader's words: a group whose attribute held nothing
   * reads "(nicht gesetzt)" on a German page, never the English "(unset)"
   * beside the page's own words (#8269), and follows the language when it
   * changes after the alert was read.
   */
  const unsetLabel: string = getUnsetText(translator);
  const seriesSummary: string = useMemo(() => {
    if (!seriesScopeQueries) {
      return "";
    }

    /*
     * Describe the narrowing that was actually applied, not the raw
     * labels: a label the queries never grouped by narrows nothing, and
     * announcing it would have the card vouch for a chart that still
     * shows every series.
     */
    return MetricSeriesScope.getAppliedSeriesLabelSummary({
      queryConfigs: seriesScopeQueries,
      seriesLabels: seriesLabels,
      unsetLabel: unsetLabel,
    });
  }, [seriesScopeQueries, seriesLabels, unsetLabel]);

  const [telemetryQuery, setTelemetryQuery] = useState<TelemetryQuery | null>(
    null,
  );
  /*
   * The window the monitor evaluated over when it raised this alert. Every
   * telemetry preview below is scoped to it, and each card shows it, so a
   * snapshot from days ago can't be mistaken for a live view.
   */
  const [telemetrySnapshotWindow, setTelemetrySnapshotWindow] =
    useState<InBetween<Date> | null>(null);

  const [severity, setSeverity] = useState<
    { id?: string | undefined; name: string; color: Color } | undefined
  >(undefined);
  const [isPrivate, setIsPrivate] = useState<boolean>(false);
  const [eventNumber, setEventNumber] = useState<string | undefined>(undefined);
  const [alertTitle, setAlertTitle] = useState<string | undefined>(undefined);
  const [alertStartedAt, setAlertStartedAt] = useState<Date | undefined>(
    undefined,
  );
  // When somebody was first paged about the alert, if anybody was.
  const [alertFirstPagedAt, setAlertFirstPagedAt] = useState<Date | undefined>(
    undefined,
  );
  /*
   * What happened and why, for the What happened card that leads the page,
   * when customer impact began (when somebody recorded it) and who or what
   * raised it: read with the alert's own row, at no extra request.
   */
  const [alertDescription, setAlertDescription] = useState<string | undefined>(
    undefined,
  );
  const [alertRootCause, setAlertRootCause] = useState<string | undefined>(
    undefined,
  );
  // How the monitor decided, under the root cause (EventEvaluationDetails).
  const [alertEvaluationDetails, setAlertEvaluationDetails] = useState<
    JSONObject | undefined
  >(undefined);
  const [alertImpactStartedAt, setAlertImpactStartedAt] = useState<
    Date | undefined
  >(undefined);
  const [alertCreatedBy, setAlertCreatedBy] = useState<
    EventStartedByInput | undefined
  >(undefined);
  // The alert's owners, teams first: nothing else on the page reads them.
  const owners: EventOwnersState = useEventOwners({
    ownerUserModelType: AlertOwnerUser,
    ownerTeamModelType: AlertOwnerTeam,
    resourceIdField: "alertId",
    resourceId: modelId,
  });
  /*
   * Header facts that come from the details card, which already reads the
   * monitor and the episode, so the header costs no extra request. Undefined
   * until that card reports in for this alert.
   */
  const [alertMonitorState, setAlertMonitorState] = useState<SubjectValue<
    Monitor | undefined
  > | null>(null);
  const alertMonitor: Monitor | undefined =
    alertMonitorState?.subjectId === modelIdString
      ? alertMonitorState.value
      : undefined;
  const [alertEpisodeState, setAlertEpisodeState] = useState<SubjectValue<
    AlertEpisode | undefined
  > | null>(null);
  const alertEpisode: AlertEpisode | undefined =
    alertEpisodeState?.subjectId === modelIdString
      ? alertEpisodeState.value
      : undefined;
  /*
   * Toggled to make the details card read its row again: its Monitor row,
   * and through it the header's Monitor fact, after the Affected Resources
   * card changed or cleared the monitor.
   */
  const [detailsRefresher, setDetailsRefresher] = useState<boolean>(false);
  /*
   * An alert raised automatically keeps the monitor it was raised with: the
   * server refuses to set, change or clear it (AlertService.onBeforeUpdate).
   * With a monitor, the Affected Resources card shows it locked and says why.
   * Without one (an SLO burn-rate or security-event alert, or one whose
   * monitor was deleted), the card leaves the Monitor field out: there is
   * nothing to show and nothing that may be picked. Read with the page's own
   * row, which lands before any card renders, so the Edit modal never offers
   * the monitor even for a moment.
   */
  const [isCreatedAutomatically, setIsCreatedAutomatically] =
    useState<boolean>(false);
  const [hasMonitor, setHasMonitor] = useState<boolean>(false);

  const [aiInvestigationStatus, setAIInvestigationStatus] =
    useState<AIInvestigationStatusState>({
      subjectId: modelIdString,
      status: null,
    });
  const currentAIInvestigationStatus: AIRunStatus | null =
    aiInvestigationStatus.subjectId === modelIdString
      ? aiInvestigationStatus.status
      : null;
  /*
   * Lifted from InvestigationPanel's own poller, exactly as on the incident
   * page, so the alert header can say an investigation is running without a
   * second request.
   */
  const onAIInvestigationStatusChange: (status: AIRunStatus | null) => void =
    useCallback(
      (status: AIRunStatus | null): void => {
        setAIInvestigationStatus(
          (
            currentStatus: AIInvestigationStatusState,
          ): AIInvestigationStatusState => {
            if (
              currentStatus.subjectId === modelIdString &&
              currentStatus.status === status
            ) {
              return currentStatus;
            }

            return { subjectId: modelIdString, status: status };
          },
        );
      },
      [modelIdString],
    );

  /*
   * The completed report's TL;DR, lifted the same way, so the header can lead
   * with it. Keyed by subject so a summary never outlives its alert.
   */
  const [aiInvestigationSummary, setAIInvestigationSummary] =
    useState<AIInvestigationSummaryState>({
      subjectId: modelIdString,
      summary: null,
    });
  const currentAIInvestigationSummary: string | null =
    aiInvestigationSummary.subjectId === modelIdString
      ? aiInvestigationSummary.summary
      : null;
  const onAIInvestigationReportSummaryChange: (summary: string | null) => void =
    useCallback(
      (summary: string | null): void => {
        setAIInvestigationSummary(
          (
            currentSummary: AIInvestigationSummaryState,
          ): AIInvestigationSummaryState => {
            if (
              currentSummary.subjectId === modelIdString &&
              currentSummary.summary === summary
            ) {
              return currentSummary;
            }

            return { subjectId: modelIdString, summary: summary };
          },
        );
      },
      [modelIdString],
    );

  /*
   * A responder's verdict on that report, lifted the same way, so the header
   * can say the report was confirmed or rejected. Keyed by subject so a
   * verdict never outlives its alert.
   */
  const [aiInvestigationVerdict, setAIInvestigationVerdict] =
    useState<AIInvestigationVerdictState>({
      subjectId: modelIdString,
      verdict: null,
    });
  const currentAIInvestigationVerdict: AIRunHumanVerdict | null =
    aiInvestigationVerdict.subjectId === modelIdString
      ? aiInvestigationVerdict.verdict
      : null;
  const onAIInvestigationVerdictChange: (
    verdict: AIRunHumanVerdict | null,
  ) => void = useCallback(
    (verdict: AIRunHumanVerdict | null): void => {
      setAIInvestigationVerdict(
        (
          currentVerdict: AIInvestigationVerdictState,
        ): AIInvestigationVerdictState => {
          if (
            currentVerdict.subjectId === modelIdString &&
            currentVerdict.verdict === verdict
          ) {
            return currentVerdict;
          }

          return { subjectId: modelIdString, verdict: verdict };
        },
      );
    },
    [modelIdString],
  );

  const [feedRefreshToken, setFeedRefreshToken] = useState<number>(0);

  const refreshFeed: () => void = useCallback((): void => {
    setFeedRefreshToken((currentToken: number): number => {
      return currentToken + 1;
    });
  }, []);

  /*
   * The AI report is out, so is its RootCause entry: the feed reads again,
   * once per run - the header's reader sees the report first, and the AI
   * card sees it again once its tab is opened (#12512).
   */
  const feedRefreshedForRunsRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  const refreshFeedAfterAnalysisAvailable: (runId: string) => void =
    useCallback(
      (runId: string): void => {
        const runKey: string = `${modelIdString}:${runId}`;

        if (feedRefreshedForRunsRef.current.has(runKey)) {
          return;
        }

        feedRefreshedForRunsRef.current.add(runKey);
        refreshFeed();
      },
      [modelIdString, refreshFeed],
    );

  /*
   * The alert's video calls: the card in the right column, and the Join
   * call button in the header for the newest one.
   */
  const videoCalls: EventVideoCallsState = useEventVideoCalls({
    kind: VideoCallEventKind.Alert,
    eventId: modelId,
    // A rule's call arrives a moment after a new alert is created.
    eventStartedAt: alertStartedAt,
  });
  // The alert's own chat channels: Open in Slack / Teams / Mattermost.
  const channelLinks: Array<WorkspaceChannelLink> = useRecordChannelLinks({
    recordType: WorkspaceChannelRecordType.Alert,
    recordId: modelId,
    // A rule's channel arrives a moment after a new alert is created.
    recordStartedAt: alertStartedAt,
  });
  // Bumped to make the header read the alert's state again.
  const [headerRefreshToken, setHeaderRefreshToken] = useState<number>(0);
  // "Escalate", for somebody an on-call policy is paging about it.
  const passOn: PassOnPageControls = usePassOnPage({
    recordType: OnCallPageRecordType.Alert,
    recordId: modelId,
    // Escalating is a new feed entry.
    onPassedOn: refreshFeed,
    // Somebody took it while the dialog asked: the page reads it again.
    onRecordChanged: () => {
      setHeaderRefreshToken((token: number): number => {
        return token + 1;
      });
      refreshData();
      refreshFeed();
    },
  });

  // Programmatic overview tab jumps (e.g. from AI header notice or Remediation links).
  const [requestedOverviewTab, setRequestedOverviewTab] = useState<
    string | undefined
  >(undefined);
  const activeOverviewTabRef: React.MutableRefObject<string> = useRef<string>(
    "Overview & Timeline",
  );
  const pendingTabActionRef: React.MutableRefObject<{
    tabName: string;
    run: () => void;
  } | null> = useRef<{ tabName: string; run: () => void } | null>(null);

  const switchOverviewTabAndRun: (tabName: string, run: () => void) => void =
    useCallback((tabName: string, run: () => void): void => {
      if (activeOverviewTabRef.current === tabName) {
        run();
        return;
      }

      pendingTabActionRef.current = { tabName, run };
      setRequestedOverviewTab(tabName);
    }, []);

  /*
   * Where a note about the alert is written, at the top of its feed, and the
   * header's "Add Note" that opens it there (#11674, #21625).
   */
  const noteComposer: FeedNoteComposerControls = useFeedNoteComposer({
    actionId: "alert-post-update-btn",
    actionLabel: translationKey("Add Note"),
    privateNoteKind: getAlertPrivateNoteKind({
      alertId: modelId,
    }),
    showFeed: (run: () => void): void => {
      switchOverviewTabAndRun("Overview & Timeline", run);
    },
    onPosted: refreshFeed,
  });

  const handleViewAIInvestigation: () => void = useCallback((): void => {
    switchOverviewTabAndRun("Telemetry & AI", () => {
      scrollToAIInvestigationPanel();
    });
  }, [switchOverviewTabAndRun]);

  useEffect(() => {
    if (typeof window === "undefined") {
      return undefined;
    }

    const handleRevealPlace: (event: Event) => void = (event: Event): void => {
      const placeId: string | undefined = (
        event as CustomEvent<{ placeId?: string }>
      ).detail?.placeId;

      if (placeId === AFFECTED_RESOURCES_PLACE_ID) {
        const from: Element | null = document.activeElement;
        switchOverviewTabAndRun("Overview & Timeline", () => {
          const element: HTMLElement | null = document.getElementById(
            AFFECTED_RESOURCES_PLACE_ID,
          );

          if (!element) {
            return;
          }

          bringPageAnchorIntoView(element);
          markPageAnchorLanded(element, { takesFocusFrom: from });
        });
      }
    };

    window.addEventListener(REVEAL_PAGE_PLACE_EVENT, handleRevealPlace);

    return () => {
      window.removeEventListener(REVEAL_PAGE_PLACE_EVENT, handleRevealPlace);
    };
  }, [switchOverviewTabAndRun]);
  const joinVideoCallAction: EventPanelAction | null = getJoinVideoCallAction(
    videoCalls.calls,
  );

  const fetchData: (options: FetchDataOptions) => Promise<void> = async (
    options: FetchDataOptions,
  ): Promise<void> => {
    // The alert this fetch was started for, captured with this render.
    const requestedModelId: string = modelIdString;

    if (requestedModelId !== currentModelIdRef.current) {
      // A card rendered for the alert the reader already left.
      return;
    }

    fetchGenerationRef.current++;
    const generation: number = fetchGenerationRef.current;

    try {
      // Independent reads: fetch them together instead of one after another.
      const [alertTimelines, alertStates, alert]: [
        ListResult<AlertStateTimeline>,
        Array<AlertState> | null,
        Alert | null,
      ] = await Promise.all([
        ModelAPI.getList<AlertStateTimeline>({
          modelType: AlertStateTimeline,
          query: {
            alertId: modelId,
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
            alertStateId: true,
          },
          sort: {
            startsAt: SortOrder.Ascending,
          },
        }),
        /*
         * The project's states: on a first load, through the cache, and
         * handed to the header too (#12443). Nothing this page does changes
         * them, so a refresh after an action keeps the ones it holds.
         */
        options.isBackgroundRefresh
          ? Promise.resolve(null)
          : AlertStateUtil.getAlertStatesToDraw(
              ProjectUtil.getCurrentProjectId(),
            ),
        ModelAPI.getItem<Alert>({
          id: modelId,
          modelType: Alert,
          select: {
            telemetryQuery: true,
            seriesLabels: true,
            isPrivate: true,
            title: true,
            createdAt: true,
            // "Acknowledged in" also says how long after paging.
            firstPagedAt: true,
            // The Created tile: how long impact had gone on, and by whom.
            impactStartedAt: true,
            createdByProbe: {
              name: true,
            },
            createdByUser: {
              name: true,
              email: true,
            },
            // The What happened card.
            description: true,
            rootCause: true,
            evaluationDetails: true,
            alertNumber: true,
            alertNumberWithPrefix: true,
            alertSeverity: {
              _id: true,
              name: true,
              color: true,
            },
            labels: {
              _id: true,
            },
            // Whether the Affected Resources card may edit the monitor.
            isCreatedAutomatically: true,
            monitorId: true,
          },
        }),
      ]);

      if (generation !== fetchGenerationRef.current) {
        return;
      }

      let telemetryQuery: TelemetryQuery | null = null;

      if (alert?.telemetryQuery) {
        telemetryQuery = JSONFunctions.deserialize(
          alert?.telemetryQuery as any,
        ) as any;

        /*
         * Rebuild the window's Date bounds. The stored blob round-trips
         * through JSON, which leaves InBetween holding ISO strings even though
         * its type says Date — and the metric chart gates bucket alignment and
         * exemplar fetching on `instanceof Date`, so both stay switched off
         * here until the bounds are real Dates again.
         */
        telemetryQuery = TelemetryQueryTimeRange.hydrate(telemetryQuery);
      }

      setTelemetrySnapshotWindow(
        TelemetryQueryTimeRange.getSnapshotWindow(telemetryQuery),
      );

      /*
       * The stored telemetryQuery is the monitor's whole-evaluation view:
       * a grouped metric monitor that breached on five hosts stamps the
       * SAME query configs onto all five alerts. Narrow it to this alert's
       * own series so the chart shows the host it is about instead of
       * every host the monitor watches.
       */
      if (telemetryQuery?.metricViewData) {
        // What the line under the charts says they were narrowed to (above).
        setSeriesScopeQueries(telemetryQuery.metricViewData.queryConfigs);

        telemetryQuery = {
          ...telemetryQuery,
          metricViewData:
            MetricSeriesScope.scopeMetricViewDataToSeries({
              metricViewData: telemetryQuery.metricViewData,
              seriesLabels: alert?.seriesLabels as JSONObject | undefined,
            }) || null,
        };
      } else {
        setSeriesScopeQueries(null);
      }

      setSeriesLabels((alert?.seriesLabels as JSONObject | undefined) || null);

      if (alert?.alertSeverity) {
        setSeverity({
          id: alert.alertSeverity.id?.toString(),
          name: alert.alertSeverity.name || "Unknown",
          color: alert.alertSeverity.color || Black,
        });
      } else {
        setSeverity(undefined);
      }

      setIsPrivate(alert?.isPrivate || false);

      setIsCreatedAutomatically(Boolean(alert?.isCreatedAutomatically));
      setHasMonitor(Boolean(alert?.monitorId));

      setAlertTitle(alert?.title || undefined);
      setAlertStartedAt(alert?.createdAt || undefined);
      setAlertFirstPagedAt(alert?.firstPagedAt || undefined);
      setAlertDescription(alert?.description || undefined);
      setAlertRootCause(alert?.rootCause || undefined);
      setAlertEvaluationDetails(
        (alert?.evaluationDetails as JSONObject | undefined) || undefined,
      );
      setAlertImpactStartedAt(alert?.impactStartedAt || undefined);
      setAlertCreatedBy({
        probe: alert?.createdByProbe,
        user: alert?.createdByUser,
        isCreatedAutomatically: alert?.isCreatedAutomatically,
      });

      setEventNumber(
        alert?.alertNumberWithPrefix ||
          (alert?.alertNumber ? "#" + alert.alertNumber : undefined),
      );

      setTelemetryQuery(telemetryQuery);
      setAlertLabels(alert?.labels);
      if (alertStates) {
        setAlertStates(alertStates);
      }
      setAlertStateTimeline(alertTimelines.data as AlertStateTimeline[]);
      setError("");
      setRefreshError("");
    } catch (err) {
      if (generation !== fetchGenerationRef.current) {
        return;
      }

      if (options.isBackgroundRefresh) {
        setRefreshError(BaseAPI.getFriendlyMessage(err));
      } else {
        setError(BaseAPI.getFriendlyMessage(err));
      }
    }

    setLoadedModelId(requestedModelId);
  };

  /*
   * Everything that changes what this page shows refreshes it in the
   * background: the cards stay mounted, so an open disclosure, the selected
   * telemetry tab, the AI panel's polling and the scroll position all survive
   * an acknowledge or an edit.
   *
   * It returns the refresh, for whoever waits for it: the header, after its
   * own state action, holds its buttons until the timeline it is handed has
   * been read again (#12443). It never fails: a failure is the refresh error.
   */
  const refreshData: () => Promise<void> = (): Promise<void> => {
    return fetchData({ isBackgroundRefresh: true }).catch((err: Error) => {
      setRefreshError(BaseAPI.getFriendlyMessage(err));
    });
  };

  const retryFirstLoad: () => void = (): void => {
    setError("");
    // Back to the skeleton while the retry is in flight.
    setLoadedModelId(null);
    fetchData({ isBackgroundRefresh: false }).catch((err: Error) => {
      setError(BaseAPI.getFriendlyMessage(err));
      setLoadedModelId(modelIdString);
    });
  };

  useEffect(() => {
    return () => {
      fetchGenerationRef.current++;
    };
  }, []);

  useEffect(() => {
    /*
     * A different alert is a first load again. The skeleton is already on
     * screen (loadedModelId still names the previous alert); forget the
     * previous alert's errors while it is. On mount these are no-ops.
     */
    currentModelIdRef.current = modelIdString;
    setError("");
    setRefreshError("");

    fetchData({ isBackgroundRefresh: false }).catch((err: Error) => {
      setError(BaseAPI.getFriendlyMessage(err));
      setLoadedModelId(modelIdString);
    });
  }, [modelIdString]);

  if (loadedModelId !== modelIdString) {
    return <EventOverviewSkeleton statCount={3} loadingText="Loading alert" />;
  }

  if (error) {
    return <ErrorMessage message={error} onRefreshClick={retryFirstLoad} />;
  }

  type GetAlertStateFunction = () => AlertState | undefined;

  /*
   * The project's acknowledged state, by name, and every state that counts
   * as acknowledged short of resolved: it and any state placed after it, up
   * to the resolved one (Common/Utils/AcknowledgedState).
   */
  const getAcknowledgeState: GetAlertStateFunction = ():
    | AlertState
    | undefined => {
    return (
      AcknowledgedStateUtil.getAcknowledgedState({
        list: StateListType.AlertState,
        states: alertStates,
      }) || undefined
    );
  };

  const acknowledgedStateIds: Array<string> =
    AcknowledgedStateUtil.getAcknowledgedUnresolvedStateIds({
      list: StateListType.AlertState,
      states: alertStates,
    }).map((stateId: ObjectID) => {
      return stateId.toString();
    });

  /*
   * The project's resolved state, by name, and every state that counts as
   * resolved: it and any state placed after it (Common/Utils/ResolvedState).
   */
  const getResolvedState: GetAlertStateFunction = ():
    | AlertState
    | undefined => {
    return (
      ResolvedStateUtil.getResolvedState({
        list: StateListType.AlertState,
        states: alertStates,
      }) || undefined
    );
  };

  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.AlertState,
      states: alertStates,
    },
  ).map((stateId: ObjectID) => {
    return stateId.toString();
  });

  const acknowledgeState: AlertState | undefined = getAcknowledgeState();
  const resolvedState: AlertState | undefined = getResolvedState();

  const timelineDates: Array<EventStateTimelineDate> = alertStateTimeline.map(
    (timeline: AlertStateTimeline): EventStateTimelineDate => {
      return {
        stateId: timeline.alertStateId?.toString(),
        startsAt: timeline.startsAt,
      };
    },
  );

  /*
   * One consistent reading of the timeline for all three numbers: time to
   * acknowledge and time to resolve both count to the FIRST such entry (a
   * later reopen does not rewrite them), and the duration runs to the current
   * resolution, or keeps ticking while the alert is open.
   */
  const responseTimes: EventResponseTimes = getEventResponseTimes({
    timelines: timelineDates,
    startedAt: alertStartedAt,
    acknowledgedStateIds: acknowledgedStateIds,
    resolvedStateIds: resolvedStateIds,
  });

  const durationStartDate: Date | undefined = responseTimes.startedAt;
  const durationEndDate: Date | undefined = getEventEndDateForCurrentState(
    timelineDates,
    resolvedStateIds,
  );

  /*
   * Where the alert stands now - open, acknowledged or resolved - for what
   * the AI card's conversation suggests: nothing offers to acknowledge what
   * is acknowledged, or what to do right now about what is resolved.
   */
  const standing: EventStanding | undefined = getEventStanding({
    timelines: timelineDates,
    acknowledgedStateIds: acknowledgedStateIds,
    resolvedStateIds: resolvedStateIds,
  });

  /*
   * Whether the reader may change the alert's state, as its header's
   * Acknowledge asks it: the conversation asks OneUptime AI to acknowledge
   * it only for a reader who may, since it acts within their permissions
   * (on a private alert, those of their teams that own it).
   */
  const mayChangeState: boolean = PermissionGate.check(
    new AlertStateTimeline(),
    ModelAction.Create,
    privateRecordOptions,
  ).isAllowed;

  type FormatDateFunction = (date: Date | undefined) => string | undefined;

  const formatDate: FormatDateFunction = (
    date: Date | undefined,
  ): string | undefined => {
    return date
      ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(date)
      : undefined;
  };

  /*
   * Who owns the alert, teams first, beside its state and severity. Add
   * owners - the Add owners list, right there - is offered only while the
   * alert is open, to a reader who may add one.
   */
  const headerFacts: Array<EventStatusFact> = [];

  const ownersFact: EventStatusFact | null = getOwnersFact({
    owners: owners.owners,
    ownersRoute: RouteUtil.populateRouteParams(
      RouteMap[PageMap.ALERT_VIEW_OWNERS] as Route,
      { modelId: modelId },
    ),
    addOwners:
      !durationEndDate && owners.canAddOwners
        ? {
            target: owners.target,
            onOwnersChanged: async (change: OwnersChange): Promise<void> => {
              // An owner added is a new feed entry too.
              if (change.wasAdded) {
                refreshFeed();
              }
              await owners.refresh();
            },
          }
        : undefined,
  });

  if (ownersFact) {
    headerFacts.push(ownersFact);
  }

  /*
   * The monitor it was raised on and the episode it belongs to, each a link
   * to its page, drawn as an incident's header draws its monitors.
   */
  if (alertMonitor?.name) {
    headerFacts.push({
      label: "Monitor",
      icon: IconProp.AltGlobe,
      value: (
        <EventFactLinks
          dataTestId="event-monitor-links"
          items={[
            {
              key: alertMonitor._id?.toString() || "monitor",
              name: alertMonitor.name,
              route: alertMonitor._id
                ? RouteUtil.populateRouteParams(
                    RouteMap[PageMap.MONITOR_VIEW] as Route,
                    { modelId: new ObjectID(alertMonitor._id.toString()) },
                  )
                : undefined,
            },
          ]}
        />
      ),
    });
  }

  if (alertEpisode?.title) {
    headerFacts.push({
      label: "Episode",
      icon: IconProp.SquareStack,
      value: (
        <EventFactLinks
          dataTestId="event-episode-links"
          items={[
            {
              key: alertEpisode._id?.toString() || "episode",
              name: alertEpisode.title,
              route: alertEpisode._id
                ? RouteUtil.populateRouteParams(
                    RouteMap[PageMap.ALERT_EPISODE_VIEW] as Route,
                    { modelId: new ObjectID(alertEpisode._id.toString()) },
                  )
                : undefined,
            },
          ]}
        />
      ),
    });
  }

  /*
   * A metrics monitor's alert: its telemetry card is the metric
   * investigation (EventMetricInvestigationPanel), not the snapshot card.
   */
  const isMetricSnapshot: boolean =
    telemetryQuery?.telemetryType === TelemetryType.Metric;

  return (
    <div>
      {refreshError ? (
        <div
          role="alert"
          className="mb-5 flex flex-col gap-2 rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-sm text-red-800 sm:flex-row sm:items-center sm:justify-between"
        >
          <span className="min-w-0 break-words">
            <ErrorSentence
              template="Could not refresh this alert. {{error}}"
              error={refreshError}
            />
          </span>
          <div className="flex shrink-0 items-center gap-3">
            <button
              type="button"
              onClick={refreshData}
              className="rounded-md text-sm font-semibold text-red-800 underline-offset-2 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-red-500 focus-visible:ring-offset-2"
            >
              {translator.translateText("Try again")}
            </button>
            <button
              type="button"
              onClick={() => {
                setRefreshError("");
              }}
              className="rounded-md text-sm font-medium text-red-700 underline-offset-2 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-red-500 focus-visible:ring-offset-2"
            >
              {translator.translateText("Dismiss")}
            </button>
          </div>
        </div>
      ) : (
        <></>
      )}

      <div className="mb-5">
        <ChangeAlertState
          alertId={modelId}
          eventNumber={eventNumber}
          title={alertTitle}
          eventStartsAt={durationStartDate}
          severity={severity}
          isPrivate={isPrivate}
          facts={headerFacts}
          secondaryActions={[
            ...passOn.actions,
            ...noteComposer.actions,
            ...(joinVideoCallAction ? [joinVideoCallAction] : []),
            ...getOpenInChatActions(channelLinks),
          ]}
          aiInvestigationStatus={currentAIInvestigationStatus}
          aiInvestigationSummary={currentAIInvestigationSummary}
          aiInvestigationVerdict={currentAIInvestigationVerdict}
          refreshToken={headerRefreshToken}
          onPostUpdate={
            noteComposer.canPostUpdate ? noteComposer.openComposer : undefined
          }
          onViewAIInvestigation={handleViewAIInvestigation}
          // What this page read, so the header reads neither again (#12443).
          states={alertStates}
          stateTimeline={alertStateTimeline}
          labels={alertLabels}
          onActionComplete={(): Promise<void> => {
            const refreshed: Promise<void> = refreshData();
            setDetailsRefresher((current: boolean): boolean => {
              return !current;
            });
            // The state change is a new feed entry.
            refreshFeed();
            // Acknowledging it ends the reader's own page, if they had one.
            passOn.refresh();
            // The header waits for the timeline it is handed to be read again.
            return refreshed;
          }}
        />
        {passOn.dialog}
      </div>

      <EventStatBar
        columns={3}
        ariaLabel="Alert response times"
        className="mb-5"
      >
        {/*
         * The response as a line from left to right: when the alert was
         * raised, then how long until it was acknowledged and resolved. How
         * long it has lasted is the header's, beside its state.
         */}
        <EventStatTile
          variant="segment"
          label="Created"
          icon={IconProp.Calendar}
          value={
            alertStartedAt ? (
              <EventStartTileValue startedAt={alertStartedAt} />
            ) : undefined
          }
          note={getImpactBeforeStartText(
            {
              impactStartedAt: alertImpactStartedAt,
              startedAt: alertStartedAt,
            },
            translator,
          )}
          description={getEventStartedByText(alertCreatedBy || {}, translator)}
        />
        <EventStatTile
          variant="segment"
          label={translator.translateTemplate("{{stateName}} in", {
            stateName: recordNameInSentence(
              StateListType.AlertState,
              acknowledgeState?.name || "Acknowledged",
            ),
          })}
          icon={IconProp.Check}
          value={getTimeToStateText(
            {
              stateList: StateListType.AlertState,
              startedAt: responseTimes.startedAt,
              reachedAt: responseTimes.acknowledgedAt,
              stateName: acknowledgeState?.name,
              fallbackStateName: "Acknowledged",
            },
            translator,
          )}
          note={getAcknowledgedAfterPagingText(
            {
              firstPagedAt: alertFirstPagedAt,
              acknowledgedAt: responseTimes.acknowledgedAt,
            },
            translator,
          )}
          description={formatDate(responseTimes.acknowledgedAt)}
        />
        <EventStatTile
          variant="segment"
          label={translator.translateTemplate("{{stateName}} in", {
            stateName: recordNameInSentence(
              StateListType.AlertState,
              resolvedState?.name || "Resolved",
            ),
          })}
          icon={IconProp.CheckCircle}
          value={getTimeToStateText(
            {
              stateList: StateListType.AlertState,
              startedAt: responseTimes.startedAt,
              reachedAt: responseTimes.resolvedAt,
              stateName: resolvedState?.name,
              fallbackStateName: "Resolved",
            },
            translator,
          )}
          description={formatDate(responseTimes.resolvedAt)}
        />
      </EventStatBar>

      <Tabs
        label="Alert sections"
        variant={TabsVariant.Underline}
        keepPanelsMounted={true}
        selectedTabName={requestedOverviewTab}
        onTabChange={(tab: Tab) => {
          activeOverviewTabRef.current = tab.name;
          setRequestedOverviewTab(undefined);

          const pending: { tabName: string; run: () => void } | null =
            pendingTabActionRef.current;

          if (pending && pending.tabName === tab.name) {
            pendingTabActionRef.current = null;
            pending.run();
          }
        }}
        tabs={[
          {
            name: "Overview & Timeline",
            children: (
              <div className="grid grid-cols-1 items-start gap-6 xl:grid-cols-3">
                <div className="min-w-0 xl:col-span-2">
                  {/*
                   * Lead with what happened - the alert's description and, once
                   * somebody knows it, its root cause - followed directly by
                   * the live timeline feed so responders at 3am never scroll
                   * past telemetry and secondary cards.
                   */}
                  <EventWhatHappenedCard<Alert>
                    modelType={Alert}
                    modelId={modelId}
                    description={alertDescription}
                    rootCause={alertRootCause}
                    evaluationDetails={alertEvaluationDetails}
                    onSaved={() => {
                      refreshData();
                      // An edited root cause is a new feed entry.
                      refreshFeed();
                    }}
                  />

                  <AlertFeedElement
                    alertId={modelId}
                    refreshToken={feedRefreshToken}
                    noteComposer={noteComposer.composer}
                    // Execute On-Call Policy follows where the alert stands.
                    standing={standing}
                  />
                </div>

                <div className="min-w-0 xl:col-span-1">
                  {/*
                   * One unified Affected Resources card: its monitor, services,
                   * infrastructure, SLOs, plus triggered series labels and
                   * copyable debug commands when a grouped metric monitor
                   * raised it.
                   */}
                  <CardModelDetail<Alert>
                    name="Affected Resources"
                    cardProps={{
                      title: "Affected Resources",
                      description:
                        "Monitors, services, infrastructure and SLOs this alert affects.",
                      headerLayout: "stacked",
                      // Where the Remediation card's "Go to Affected Resources" lands.
                      id: AFFECTED_RESOURCES_PLACE_ID,
                    }}
                    createEditModalWidth={ModalWidth.Medium}
                    isEditable={true}
                    editButtonText="Edit"
                    onSaveSuccess={() => {
                      /*
                       * The save can have set, moved or cleared a manual alert's
                       * monitor. This card reads its row again by itself, but the
                       * details card's Monitor row (which also feeds the header's
                       * Monitor fact) and the page's own row, which decides how the
                       * Monitor field is offered, are read elsewhere, so both read
                       * again; and the change is a new feed entry.
                       */
                      setDetailsRefresher((current: boolean): boolean => {
                        return !current;
                      });
                      refreshData();
                      refreshFeed();
                    }}
                    formFields={[
                      {
                        /*
                         * Alert.monitor is a single relation, so it gets a dropdown of
                         * its own rather than a place in the picker below, as on the
                         * Create page. ModelForm loads it as an id and saves it back
                         * as a relation; clearing the dropdown saves null, which
                         * removes the monitor.
                         */
                        field: { monitor: true },
                        title: "Monitor",
                        description: isCreatedAutomatically
                          ? "This alert was raised by this monitor, which resolves it automatically when the monitor recovers, so it can't be moved to another monitor or removed."
                          : "Select the monitor affected by this alert.",
                        fieldType: FormFieldSchemaType.Dropdown,
                        dropdownModal: {
                          type: Monitor,
                          labelField: "name",
                          valueField: "_id",
                        },
                        required: false,
                        // The Create page's wording, which every locale translates.
                        placeholder: "Select Monitor",
                        disabled: isCreatedAutomatically,
                        /*
                         * Hidden, not locked, on an automatic alert with no monitor.
                         * ModelForm still loads the field and submits the null it
                         * holds, which the server reads as no change.
                         */
                        showIf: (): boolean => {
                          return !isCreatedAutomatically || hasMonitor;
                        },
                      },
                      {
                        /*
                         * The picker edits the ManyToMany affected resources. It is
                         * anchored on `hosts`; its payload is split back into each
                         * relation by the onChange below.
                         */
                        field: { hosts: true },
                        title: "Other Affected Resources",
                        description:
                          "Search and attach the hosts, network devices, clusters, databases, cloud resources or services this alert affects.",
                        fieldType: FormFieldSchemaType.CustomComponent,
                        required: false,
                        getCustomElement: (
                          values: FormValues<Alert>,
                          elementProps: CustomElementProps,
                        ) => {
                          return (
                            <AffectedResourcesPicker
                              hosts={values.hosts as Array<Host>}
                              networkDevices={
                                values.networkDevices as Array<NetworkDevice>
                              }
                              kubernetesClusters={
                                values.kubernetesClusters as Array<KubernetesCluster>
                              }
                              dockerHosts={
                                values.dockerHosts as Array<DockerHost>
                              }
                              podmanHosts={
                                values.podmanHosts as Array<PodmanHost>
                              }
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
                              cephClusters={
                                values.cephClusters as Array<CephCluster>
                              }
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
                              services={values.services as Array<Service>}
                              resourceTypes={[
                                "Host",
                                "NetworkDevice",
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
                                "Service",
                              ]}
                              monitorFieldTitle="Monitor"
                              ariaLabelledby={elementProps.ariaLabelledby}
                              onChange={(payload: unknown) => {
                                elementProps.onChange?.(payload);
                              }}
                            />
                          );
                        },
                        onChange: (
                          value: unknown,
                          currentValues: FormValues<Alert>,
                          setNewFormValues: (values: FormValues<Alert>) => void,
                        ) => {
                          if (isAffectedResourcesPayload(value)) {
                            const payload: typeof value = value;
                            queueMicrotask(() => {
                              setNewFormValues({
                                ...currentValues,
                                hosts: payload.hosts,
                                networkDevices: payload.networkDevices,
                                kubernetesClusters: payload.kubernetesClusters,
                                dockerHosts: payload.dockerHosts,
                                podmanHosts: payload.podmanHosts,
                                proxmoxClusters: payload.proxmoxClusters,
                                openStackClouds: payload.openStackClouds,
                                vmwareVCenters: payload.vmwareVCenters,
                                xcpNgPools: payload.xcpNgPools,
                                cephClusters: payload.cephClusters,
                                storageArrays: payload.storageArrays,
                                dockerSwarmClusters:
                                  payload.dockerSwarmClusters,
                                iotFleets: payload.iotFleets,
                                databaseServers: payload.databaseServers,
                                cloudResources: payload.cloudResources,
                                services: payload.services,
                              } as FormValues<Alert>);
                            });
                          }
                        },
                      },
                      /*
                       * Hidden registrations so ModelForm.getSelectFields includes
                       * kubernetesClusters/dockerHosts/services.
                       */
                      {
                        field: { networkDevices: true },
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
                      style: DetailStyle.Compact,
                      modelType: Alert,
                      id: "model-detail-alert-affected-resources",
                      fields: [
                        {
                          field: {
                            /*
                             * Edited with the Monitor dropdown above. The alert's
                             * "created" feed item names its monitor under Resources
                             * Affected; left out here, a monitor's alert read "No
                             * resources affected" right beside that feed item.
                             */
                            monitor: {
                              name: true,
                              _id: true,
                            },
                            hosts: {
                              name: true,
                              _id: true,
                            },
                            networkDevices: {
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
                              // Opens an environment in App Platforms, a resource in Cloud.
                              cloudResourceKind: true,
                            },
                            services: {
                              name: true,
                              _id: true,
                              serviceColor: true,
                            },
                            /*
                             * Shown, never edited: the picker above does not offer
                             * SLOs and no hidden registration loads them into the
                             * form, so saving other resources leaves the link a burn
                             * rate rule wrote untouched.
                             */
                            serviceLevelObjectives: {
                              name: true,
                              _id: true,
                            },
                          },
                          title: "",
                          fieldType: FieldType.Element,
                          getElement: (item: Alert): ReactElement => {
                            return (
                              <AffectedResourcesDisplay
                                monitors={
                                  !hasConcreteAffectedResources(item) &&
                                  item.monitor
                                    ? [item.monitor]
                                    : []
                                }
                                hosts={item.hosts || []}
                                networkDevices={item.networkDevices || []}
                                kubernetesClusters={
                                  item.kubernetesClusters || []
                                }
                                dockerHosts={item.dockerHosts || []}
                                podmanHosts={item.podmanHosts || []}
                                proxmoxClusters={item.proxmoxClusters || []}
                                openStackClouds={item.openStackClouds || []}
                                vmwareVCenters={item.vmwareVCenters || []}
                                xcpNgPools={item.xcpNgPools || []}
                                cephClusters={item.cephClusters || []}
                                storageArrays={item.storageArrays || []}
                                dockerSwarmClusters={
                                  item.dockerSwarmClusters || []
                                }
                                iotFleets={item.iotFleets || []}
                                databaseServers={item.databaseServers || []}
                                cloudResources={item.cloudResources || []}
                                services={item.services || []}
                                serviceLevelObjectives={
                                  item.serviceLevelObjectives || []
                                }
                                columns={1}
                              />
                            );
                          },
                        },
                      ],
                      modelId: modelId,
                    }}
                  >
                    <AlertAffectedResources
                      alertId={modelId}
                      seriesLabels={seriesLabels}
                      hideCard={true}
                    />
                  </CardModelDetail>

                  <EventVideoCallsCard
                    kind={VideoCallEventKind.Alert}
                    eventId={modelId}
                    calls={videoCalls.calls}
                    hasLoaded={videoCalls.hasLoaded}
                    error={videoCalls.error}
                    onRetry={videoCalls.refresh}
                    onChanged={() => {
                      videoCalls.refresh();
                      // A started call is a new feed entry.
                      refreshFeed();
                    }}
                  />

                  {/* Who is in the alert's own channel, beside its call. */}
                  <RecordChannelMembersCard
                    recordType={WorkspaceChannelRecordType.Alert}
                    recordId={modelId}
                    links={channelLinks}
                    // Somebody added is a new feed entry.
                    onChanged={refreshFeed}
                  />

                  {/*
                   * A form submission's follow-up, when a form created this record:
                   * a reply is a new private note in the feed.
                   */}
                  <FormFollowUpRecordCard
                    recordType={FormTargetType.Alert}
                    recordId={modelId}
                    onChanged={refreshFeed}
                  />

                  {/*
                   * Who was told about the alert, by what, and what failed, as it
                   * happened (#7075): read again while it is open, and when the page
                   * does something that tells people.
                   */}
                  <WhoWasToldCard
                    recordKind={OnCallTestPageRecordKind.Alert}
                    recordId={modelId}
                    isLive={standing !== EventStanding.Resolved}
                    // An alert starts when it is created (#12435).
                    recordCreatedAt={alertStartedAt}
                    refreshToken={feedRefreshToken}
                  />

                  {/* Alert View  */}
                  <CardModelDetail<Alert>
                    name="Alert Details"
                    cardProps={{
                      title: "Alert Details",
                      description: "Key facts about this alert.",
                      headerLayout: "stacked",
                    }}
                    refresher={detailsRefresher}
                    isEditable={true}
                    editButtonText="Edit"
                    onSaveSuccess={() => {
                      // refresh page-level state (title/severity/visibility pills) shown in the header above.
                      refreshData();
                      refreshFeed();
                    }}
                    formFields={[
                      {
                        field: {
                          title: true,
                        },
                        title: "Alert Title",
                        fieldType: FormFieldSchemaType.Text,
                        required: true,
                        placeholder: "Alert Title",
                        validation: {
                          minLength: 2,
                        },
                      },

                      {
                        field: {
                          alertSeverity: true,
                        },
                        title: "Alert Severity",
                        description: "What type of alert is this?",
                        fieldType: FormFieldSchemaType.Dropdown,
                        dropdownModal: {
                          type: AlertSeverity,
                          labelField: "name",
                          valueField: "_id",
                          sort: {
                            order: SortOrder.Ascending,
                          },
                        },
                        required: true,
                        placeholder: "Alert Severity",
                      },
                      getLabelsFormField<Alert>({
                        collapsibleSection: advancedSection,
                      }),
                      {
                        field: {
                          isPrivate: true,
                        },
                        title: "Private Alert",
                        description:
                          "Only the alert's owners, Project Admins and Project Owners can see it.",
                        fieldType: FormFieldSchemaType.Toggle,
                        required: false,
                        collapsibleSection: advancedSection,
                      },
                    ]}
                    modelDetailProps={{
                      selectMoreFields: {
                        alertNumberWithPrefix: true,
                        isPrivate: true,
                        // Read without the episode itself when it is private and not yours.
                        alertEpisodeId: true,
                      },
                      onItemLoaded: (item: Alert): void => {
                        // The header's "Monitor" and "Episode" facts, from the row this card already reads.
                        setAlertMonitorState({
                          subjectId: modelIdString,
                          value: item.monitor || undefined,
                        });
                        setAlertEpisodeState({
                          subjectId: modelIdString,
                          value: item.alertEpisode || undefined,
                        });
                      },
                      showDetailsInNumberOfColumns: 1,
                      style: DetailStyle.Compact,
                      modelType: Alert,
                      id: "model-detail-alerts",
                      /*
                       * Who or what raised it is the stat bar's Created tile, under
                       * when; the card's ID line keeps the record's Created, as
                       * every details card's does.
                       */
                      fields: [
                        {
                          field: {
                            createdAt: true,
                          },
                          title: "Created At",
                          fieldType: FieldType.DateTime,
                        },
                        {
                          /*
                           * Alert.monitor is a single relation, edited with its own
                           * dropdown on the Affected Resources card, so it gets its
                           * own row here too.
                           */
                          field: {
                            monitor: {
                              name: true,
                              _id: true,
                            },
                          },
                          title: "Monitor",
                          fieldType: FieldType.Element,
                          getElement: (item: Alert): ReactElement => {
                            if (!item.monitor) {
                              return (
                                <span className="text-gray-500">
                                  {translator.translateText("No monitor")}
                                </span>
                              );
                            }

                            return <MonitorElement monitor={item.monitor} />;
                          },
                        },
                        {
                          field: {
                            alertEpisode: {
                              title: true,
                              _id: true,
                            },
                          },
                          title: "Episode",
                          fieldType: FieldType.Element,
                          getElement: (item: Alert): ReactElement => {
                            if (item.alertEpisode) {
                              return (
                                <AlertEpisodeElement
                                  alertEpisode={item.alertEpisode}
                                />
                              );
                            }

                            /*
                             * In an episode the server read back without it: a
                             * private one, which only its owners, Project Owners
                             * and Project Admins see (#9102).
                             */
                            if (item.alertEpisodeId) {
                              return (
                                <span className="text-gray-500">
                                  {translator.translateText(
                                    "In a private episode",
                                  )}
                                </span>
                              );
                            }

                            return (
                              <span className="text-gray-500">
                                {translator.translateText(
                                  "Not part of an episode",
                                )}
                              </span>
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
                          getElement: (item: Alert): ReactElement => {
                            return (
                              <OnCallDutyPoliciesView
                                onCallPolicies={item.onCallDutyPolicies || []}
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
                          getElement: (item: Alert): ReactElement => {
                            return (
                              <LabelsElement labels={item["labels"] || []} />
                            );
                          },
                        },
                        {
                          field: {
                            alertNumber: true,
                            alertNumberWithPrefix: true,
                          },
                          title: "Alert Number",
                          fieldType: FieldType.Element,
                          getElement: (item: Alert): ReactElement => {
                            if (!item.alertNumber) {
                              return <EmptyValue />;
                            }

                            return (
                              <span className="font-semibold text-gray-900">
                                {item.alertNumberWithPrefix ||
                                  `#${item.alertNumber}`}
                              </span>
                            );
                          },
                        },
                        {
                          field: {
                            _id: true,
                          },
                          title: "Alert ID",
                          fieldType: FieldType.ObjectID,
                        },
                      ],
                      modelId: modelId,
                    }}
                  />

                  {/*
                   * The project's own measurements worked out for this alert, under
                   * its other facts. Drawn only when the project shows some on alert
                   * pages.
                   */}
                  <EventMeasurementsCard
                    source={ALERT_EVENT_MEASUREMENTS}
                    eventId={modelId}
                    isEventOver={Boolean(durationEndDate)}
                    refreshKey={getEventMeasurementRefreshKey({
                      timeline: alertStateTimeline,
                    })}
                    headerLayout="stacked"
                  />

                  <OverviewCustomFields
                    modelId={modelId}
                    modelType={Alert}
                    customFieldType={AlertCustomField}
                    resourceName="Alert"
                    headerLayout="stacked"
                  />
                </div>
              </div>
            ),
          },
          {
            name: "Telemetry & AI",
            children: (
              <div className="space-y-6">
                {/*
                 * The header's AI status, report summary and verdict, read
                 * on their own - and nothing else of the investigation -
                 * until this tab is opened, when the AI card below reads
                 * them with the rest (#12512). It draws nothing.
                 */}
                <InvestigationHeaderReader
                  subjectType="alert"
                  subjectId={modelId}
                  onStatusChange={onAIInvestigationStatusChange}
                  onReportSummaryChange={onAIInvestigationReportSummaryChange}
                  onVerdictChange={onAIInvestigationVerdictChange}
                  onAnalysisAvailable={refreshFeedAfterAnalysisAvailable}
                  isRecordResolved={standing === EventStanding.Resolved}
                />

                {/*
                 * What only a reader of this tab needs reads what it shows
                 * when the tab is first opened, not with the page: the AI
                 * investigation, whose events, report and evidence are its
                 * card's alone (#12512), the monitor's telemetry, which is
                 * ClickHouse reads, its summary and the data lineage
                 * (#12429).
                 */}
                <MountWhenTabOpened>
                  <InvestigationPanel
                    subjectType="alert"
                    subjectId={modelId}
                    onStatusChange={onAIInvestigationStatusChange}
                    onReportSummaryChange={onAIInvestigationReportSummaryChange}
                    onVerdictChange={onAIInvestigationVerdictChange}
                    onAnalysisAvailable={refreshFeedAfterAnalysisAvailable}
                    // Nothing is tried again on a resolved alert.
                    isRecordResolved={standing === EventStanding.Resolved}
                    renderConversation={(
                      slot: InvestigationConversationSlot,
                    ) => {
                      return (
                        <InvestigationConversation
                          subjectType="alert"
                          subjectId={modelId}
                          investigationStage={slot.investigationStage}
                          fold={slot.fold}
                          standing={standing}
                          mayChangeState={mayChangeState}
                        />
                      );
                    }}
                  />

                  {isMetricSnapshot && telemetryQuery ? (
                    /*
                     * A metrics monitor's alert: the metrics it watched, to
                     * investigate right here - any time range, the ones around the
                     * alert first, any other metric - with its moments marked on
                     * the charts, and the other tabs on the same time range.
                     */
                    <EventMetricInvestigationPanel
                      telemetryQuery={telemetryQuery}
                      evaluationWindow={telemetrySnapshotWindow}
                      seriesSummary={seriesSummary}
                      seriesLabels={seriesLabels}
                      subject={EventMetricSubject.Alert}
                      eventId={modelIdString}
                      startedAt={responseTimes.startedAt}
                      endedAt={durationEndDate}
                      impactStartedAt={alertImpactStartedAt}
                      stateTimeline={timelineDates}
                      states={alertStates}
                      stateList={StateListType.AlertState}
                    />
                  ) : (
                    <></>
                  )}

                  {telemetryQuery && !isMetricSnapshot && (
                    /*
                     * A logs, traces or exceptions monitor's alert: what its query
                     * finds, over the window the monitor evaluated or any range
                     * around the alert the reader picks, with the other signals on
                     * tabs that follow the same range.
                     */
                    <TelemetrySnapshotPanel
                      telemetryQuery={telemetryQuery}
                      snapshotWindow={telemetrySnapshotWindow}
                      seriesSummary={seriesSummary}
                      eventNoun="alert"
                      subject={EventMetricSubject.Alert}
                      startedAt={responseTimes.startedAt}
                      endedAt={durationEndDate}
                    />
                  )}

                  <MonitorSummarySnapshotCard alertId={modelId} />

                  <DataAlertLineage alertId={modelId} />
                </MountWhenTabOpened>
              </div>
            ),
          },
          {
            name: "Runbooks",
            children: (
              <div className="space-y-6">
                {/* The runbooks list reads when the tab is first opened (#12429). */}
                <MountWhenTabOpened>
                  <EntityRunbooks alertId={modelId} hideIfEmpty={false} />
                </MountWhenTabOpened>
              </div>
            ),
          },
        ]}
      />
    </div>
  );
};

export default AlertView;
