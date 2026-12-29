import AffectedResourcesDisplay from "../../../Components/AffectedResources/AffectedResourcesDisplay";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import { RecordLabels } from "Common/Utils/StateLabels";
import { StateListType } from "Common/Utils/StateOrder";
import ChangeIncidentState from "../../../Components/Incident/ChangeState";
import IncidentPostmortemPromptCard from "../../../Components/Incident/IncidentPostmortemPromptCard";
import LabelsElement from "Common/UI/Components/Label/Labels";
import OnCallDutyPoliciesView from "../../../Components/OnCallPolicy/OnCallPolicies";
import SubscriberNotificationStatus, {
  ResendNotificationOptions,
} from "../../../Components/StatusPageSubscribers/SubscriberNotificationStatus";
import SubscriberNotificationResendCopy from "../../../Components/StatusPageSubscribers/SubscriberNotificationResendCopy";
import SubscriberAudienceSummary from "../../../Components/Incident/SubscriberAudienceSummary";
import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { DetailStyle } from "Common/UI/Components/Detail/Detail";
import FieldType from "Common/UI/Components/Types/FieldType";
import BooleanValue from "Common/UI/Components/Detail/BooleanValue";
import BaseAPI from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import ProjectUtil from "Common/UI/Utils/Project";
import IncidentStateUtil from "../../../Utils/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import getLabelsFormField from "../../../Utils/Form/LabelsFormField";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { canWriteNoteColumn } from "../../../Components/EventNotes/EventNotesUtil";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import User from "Common/UI/Utils/User";
import TelemetryType from "Common/Types/Telemetry/TelemetryType";
import JSONFunctions from "Common/Types/JSONFunctions";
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
import IncidentFeedElement from "../../../Components/Incident/IncidentFeed";
import PublicNoteSubscriberNotificationDefault from "Common/Types/StatusPage/PublicNoteSubscriberNotificationDefault";
import InvestigationPanel, {
  InvestigationConversationSlot,
} from "../../../Components/AI/InvestigationPanel";
import InvestigationHeaderReader from "../../../Components/AI/InvestigationHeaderReader";
import InvestigationConversation from "../../../Components/AI/InvestigationConversation/InvestigationConversation";
import EntityRunbooks from "../../../Components/Runbook/EntityRunbooks";
import MountWhenTabOpened from "Common/UI/Components/Tabs/MountWhenTabOpened";
import { AFFECTED_RESOURCES_PLACE_ID } from "../../../Components/AutoRemediation/RemediationDecisionLines";
import { REVEAL_PAGE_PLACE_EVENT } from "../../../Components/AutoRemediation/RemediationDecisionList";
import { scrollToAIInvestigationPanel } from "../../../Components/AI/AIInvestigationStatus";
import {
  bringPageAnchorIntoView,
  markPageAnchorLanded,
} from "Common/UI/Utils/PageAnchor";
import IncidentAffectedResources from "./AffectedResources";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import useHeroPostUpdate, {
  HeroPostUpdateControls,
} from "../../../Components/EventNotes/useHeroPostUpdate";
import {
  getIncidentPrivateNoteKind,
  getIncidentPublicNoteKind,
} from "../../../Components/EventNotes/NoteKinds/IncidentNoteKinds";
import MonitorSummarySnapshotCard from "../../../Components/Monitor/MonitorSummarySnapshotCard";
import IncidentMemberRoleAssignment from "../../../Components/Incident/IncidentMemberRoleAssignment";
import {
  EventRoleGates,
  useIncidentRoleGates,
} from "../../../Utils/EventRoleGates";
import {
  assignIncidentRole,
  reassignIncidentRole,
} from "../../../Utils/EventRoleAssignment";
import { OwnersChange } from "../../../Components/Owners/AddOwners";
import { PeoplePickerOption } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import AppLink from "../../../Components/AppLink/AppLink";
import EventOverviewSkeleton from "../../../Components/EventView/EventOverviewSkeleton";
import {
  EventPanelAction,
  EventStatusFact,
} from "../../../Components/EventView/EventStatusPanel";
import EventVideoCallsCard, {
  scrollToCallSummary,
} from "../../../Components/VideoCall/EventVideoCallsCard";
import WhoWasToldCard from "../../../Components/WhoWasTold/WhoWasToldCard";
import { OnCallTestPageRecordKind } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import IncidentSecurityCard from "../../../Components/SecurityConnections/IncidentSecurityCard";
import CallSummarySection from "../../../Components/AI/CallSummary/CallSummarySection";
import IncidentVideoCall from "Common/Models/DatabaseModels/IncidentVideoCall";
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
import Monitor from "Common/Models/DatabaseModels/Monitor";
import {
  getIncidentAffectedResourcesFormFields,
  onBeforeIncidentAffectedResourcesUpdate,
} from "../../../Components/Incident/IncidentAffectedResourcesFormFields";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import IncidentCreatedRenotify from "Common/Types/StatusPage/IncidentCreatedRenotify";
import IncidentCreatedResend from "Common/Types/StatusPage/IncidentCreatedResend";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import IncidentStatusPageScopeCopy from "../../../Components/Incident/IncidentStatusPageScopeCopy";
import IncidentStatusPageScopeView from "../../../Components/Incident/IncidentStatusPageScopeView";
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
import EventFactLinks, {
  EventFactLinkItem,
} from "../../../Components/EventView/EventFactLinks";
import EventWhatHappenedCard from "../../../Components/EventView/EventWhatHappenedCard";
import {
  getCommanderFact,
  getOwnersFact,
} from "../../../Components/EventView/EventPeopleFacts";
import useEventOwners, {
  EventOwnersState,
} from "../../../Components/EventView/useEventOwners";
import {
  EventRoleMember,
  EventRolesSnapshot,
  PrimaryRoleHolding,
  getPrimaryRoleHolding,
  withRoleGiven,
  withRoleReassigned,
} from "../../../Utils/EventPeople";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import ChangeMonitorStatusToElement from "../../../Components/MonitorStatus/ChangeMonitorStatusToElement";
import OverviewCustomFields from "../../../Components/CustomFields/OverviewCustomFields";
import EventMeasurementsCard from "../../../Components/Measurement/EventMeasurementsCard";
import {
  INCIDENT_EVENT_MEASUREMENTS,
  getEventMeasurementRefreshKey,
} from "../../../Utils/Measurement/EventMeasurements";
import IncidentCustomField from "Common/Models/DatabaseModels/IncidentCustomField";
import AIRunHumanVerdict from "Common/Types/AI/AIRunHumanVerdict";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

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
 * A value that belongs to one incident. The page stays mounted when the reader
 * moves to another incident on the same route, so anything a card reported is
 * stamped with the incident it was reported for and read only while that is
 * still the incident on screen.
 */
interface SubjectValue<T> {
  subjectId: string;
  value: T;
}

interface FetchDataOptions {
  /*
   * A refresh after an action, an edit or a role change. The page is already
   * on screen, so it stays mounted and a failure is reported inline instead
   * of replacing everything with an error.
   */
  isBackgroundRefresh: boolean;
}

// How many monitor names the header lists before "+N more".
const MAX_HEADER_MONITORS: number = 2;

// Join call for the newest call, when the incident has one.
function getJoinVideoCallActions(
  videoCalls: EventVideoCallsState,
): Array<EventPanelAction> {
  const action: EventPanelAction | null = getJoinVideoCallAction(
    videoCalls.calls,
  );

  return action ? [action] : [];
}

// What the incident's gates ask about.
const PRIVATE_RECORD_INCIDENT: Incident = new Incident();

const IncidentView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const modelIdString: string = modelId.toString();
  /*
   * What the reader holds on this incident when it is private: its changes -
   * sending its notifications again, giving its roles - are offered only
   * when a team of theirs that owns it may make them (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_INCIDENT);
  /*
   * What the header offers of the commander's role - Assign and the name
   * that hands it on - as the roles card asks it, with what the server says
   * the reader may do on this incident (EventRoleGates, #10272).
   */
  const roleGates: EventRoleGates = useIncidentRoleGates();

  const [incidentStateTimeline, setIncidentStateTimeline] = useState<
    IncidentStateTimeline[]
  >([]);
  const [incidentStates, setIncidentStates] = useState<IncidentState[]>([]);
  // Its labels: the header offers no state that is only for others (#13775).
  const [incidentLabels, setIncidentLabels] = useState<RecordLabels>(undefined);

  // A failed FIRST load, which replaces the page.
  const [error, setError] = useState<string>("");
  // A failed background refresh, shown above the still-mounted page.
  const [refreshError, setRefreshError] = useState<string>("");
  /*
   * Which incident the page-level state below was loaded for (or failed to
   * load for). Until it is the incident in the URL, the page renders only the
   * skeleton. This is decided at render time, not reset in an effect: the
   * page stays mounted when the reader follows a link to another incident, and
   * an effect runs only after a render that would already have handed every
   * card the new id over the previous incident's header, and fired all of
   * their requests before unmounting them again. Refreshes never clear it.
   */
  const [loadedModelId, setLoadedModelId] = useState<string | null>(null);
  /*
   * Bumped by every fetch and on unmount. A response only lands while no
   * newer fetch has started, so two overlapping refreshes can never leave the
   * older data on screen.
   */
  const fetchGenerationRef: React.MutableRefObject<number> = useRef<number>(0);
  /*
   * The incident the page is on now. A callback from a card rendered for the
   * previous incident can still fire after the switch (a save or a state
   * change that lands late); its refresh must not cancel this incident's load.
   */
  const currentModelIdRef: React.MutableRefObject<string> =
    useRef<string>(modelIdString);

  const [telemetryQuery, setTelemetryQuery] = useState<TelemetryQuery | null>(
    null,
  );
  /*
   * The window the monitor evaluated over when it opened this incident. Every
   * telemetry preview below is scoped to it, and each card shows it, so a
   * snapshot from days ago can't be mistaken for a live view.
   */
  const [telemetrySnapshotWindow, setTelemetrySnapshotWindow] =
    useState<InBetween<Date> | null>(null);
  /*
   * The queries a grouped metric monitor's incident was narrowed from, for the
   * line that says to what. Null when its snapshot holds no metric view.
   */
  const [seriesScopeQueries, setSeriesScopeQueries] =
    useState<Array<MetricQueryConfigData> | null>(null);
  // The raw series labels, handed to the affected resource card below.
  const [seriesLabels, setSeriesLabels] = useState<JSONObject | null>(null);

  /*
   * "host.name = prod-01" when a grouped metric monitor opened this incident
   * for one series. Empty for whole-monitor incidents. Said as the page is
   * drawn, in the reader's words: a group whose attribute held nothing
   * reads "(nicht gesetzt)" on a German page, never the English "(unset)"
   * beside the page's own words (#8269), and follows the language when it
   * changes after the incident was read.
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
  const [isPrivate, setIsPrivate] = useState<boolean>(false);
  /*
   * Off when the incident was declared without notifying status page
   * subscribers; the state change and public note forms then start with
   * "Notify Status Page Subscribers" unticked.
   */
  const [
    notifyStatusPageSubscribersByDefault,
    setNotifyStatusPageSubscribersByDefault,
  ] = useState<boolean>(true);
  const [eventNumber, setEventNumber] = useState<string | undefined>(undefined);
  const [incidentTitle, setIncidentTitle] = useState<string | undefined>(
    undefined,
  );
  const [incidentStartedAt, setIncidentStartedAt] = useState<Date | undefined>(
    undefined,
  );
  /*
   * When the incident was created, which its declared time need not be:
   * its paging starts then, and Who Was Told reads often for its first
   * minutes (#12435).
   */
  const [incidentCreatedAt, setIncidentCreatedAt] = useState<Date | undefined>(
    undefined,
  );
  /*
   * What happened and why, for the What happened card that leads the page,
   * and when customer impact began, when somebody recorded it: read with
   * the incident's own row, so the card costs no request of its own.
   */
  const [incidentDescription, setIncidentDescription] = useState<
    string | undefined
  >(undefined);
  const [incidentRootCause, setIncidentRootCause] = useState<
    string | undefined
  >(undefined);
  // How the monitor decided, under the root cause (EventEvaluationDetails).
  const [incidentEvaluationDetails, setIncidentEvaluationDetails] = useState<
    JSONObject | undefined
  >(undefined);
  const [incidentImpactStartedAt, setIncidentImpactStartedAt] = useState<
    Date | undefined
  >(undefined);
  // Who or what declared it, for "By eu-west-1 probe" under the Declared tile.
  const [incidentDeclaredBy, setIncidentDeclaredBy] = useState<
    EventStartedByInput | undefined
  >(undefined);
  // When somebody was first paged about the incident, if anybody was.
  const [incidentFirstPagedAt, setIncidentFirstPagedAt] = useState<
    Date | undefined
  >(undefined);
  const [severity, setSeverity] = useState<
    { id?: string | undefined; name: string; color: Color } | undefined
  >(undefined);
  const [linkedAlertCount, setLinkedAlertCount] = useState<number>(0);
  const [hasPostmortemNote, setHasPostmortemNote] = useState<boolean>(false);
  const [postmortemStatus, setPostmortemStatus] = useState<
    { name: string; color?: Color | undefined } | undefined
  >(undefined);
  const [
    isPostmortemDraftWaitingForCallTranscript,
    setIsPostmortemDraftWaitingForCallTranscript,
  ] = useState<boolean>(false);
  /*
   * Header facts that come from cards which already load them (the roles
   * card and the affected resources card), so the header costs no extra
   * request. Undefined until those cards report in for this incident.
   */
  const [rolesSnapshot, setRolesSnapshot] =
    useState<SubjectValue<EventRolesSnapshot> | null>(null);
  const currentRolesSnapshot: EventRolesSnapshot | undefined =
    rolesSnapshot?.subjectId === modelIdString
      ? rolesSnapshot.value
      : undefined;
  const onRolesLoaded: (
    recordId: string,
    snapshot: EventRolesSnapshot,
  ) => void = useCallback(
    (recordId: string, snapshot: EventRolesSnapshot): void => {
      setRolesSnapshot({ subjectId: recordId, value: snapshot });
    },
    [],
  );
  // The incident's owners, teams first: nothing else on the page reads them.
  const owners: EventOwnersState = useEventOwners({
    ownerUserModelType: IncidentOwnerUser,
    ownerTeamModelType: IncidentOwnerTeam,
    resourceIdField: "incidentId",
    resourceId: modelId,
  });
  /*
   * Bumped when the header's Assign gave the commander, so the roles card
   * reads the incident's roles again and shows the same.
   */
  const [rolesRefreshToken, setRolesRefreshToken] = useState<number>(0);
  const [affectedMonitorsState, setAffectedMonitorsState] =
    useState<SubjectValue<Array<Monitor>> | null>(null);
  const affectedMonitors: Array<Monitor> | undefined =
    affectedMonitorsState?.subjectId === modelIdString
      ? affectedMonitorsState.value
      : undefined;
  // Toggled to make the details card read its row again (after a resend).
  const [detailsRefresher, setDetailsRefresher] = useState<boolean>(false);
  /*
   * A failed resend of subscriber notifications, shown under the status it
   * failed to change. It is not a refresh failure: refreshing the page does
   * not retry the resend, so a successful refresh must not clear it.
   */
  const [resendNotificationErrorState, setResendNotificationErrorState] =
    useState<SubjectValue<string> | null>(null);
  const resendNotificationError: string =
    resendNotificationErrorState?.subjectId === modelIdString
      ? resendNotificationErrorState.value
      : "";

  const [aiInvestigationStatus, setAIInvestigationStatus] =
    useState<AIInvestigationStatusState>({
      subjectId: modelIdString,
      status: null,
    });
  const currentAIInvestigationStatus: AIRunStatus | null =
    aiInvestigationStatus.subjectId === modelIdString
      ? aiInvestigationStatus.status
      : null;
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
   * The completed report's TL;DR, lifted from InvestigationPanel the same way
   * as the status, so the header can lead with it. Keyed by subject so a
   * summary never outlives the incident it belongs to.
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
   * verdict never outlives its incident.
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
   * The incident's video calls: the card in the right column, and the Join
   * call button in the header for the newest one.
   */
  const videoCalls: EventVideoCallsState = useEventVideoCalls({
    kind: VideoCallEventKind.Incident,
    eventId: modelId,
    // A rule's call arrives a moment after a new incident is created.
    eventStartedAt: incidentStartedAt,
  });

  // The incident's own chat channels: Open in Slack / Teams / Mattermost.
  const channelLinks: Array<WorkspaceChannelLink> = useRecordChannelLinks({
    recordType: WorkspaceChannelRecordType.Incident,
    recordId: modelId,
    // A rule's channel arrives a moment after a new incident is created.
    recordStartedAt: incidentStartedAt,
  });

  // Bumped to make the header read the incident's state again.
  const [headerRefreshToken, setHeaderRefreshToken] = useState<number>(0);

  // "Escalate", for somebody an on-call policy is paging about it.
  const passOn: PassOnPageControls = usePassOnPage({
    recordType: OnCallPageRecordType.Incident,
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

  /*
   * Hero "Post Update" action (#11674): opens the shared note composer from
   * the top header in 1 click without scrolling down to the timeline feed.
   */
  const heroPostUpdate: HeroPostUpdateControls = useHeroPostUpdate({
    actionId: "incident-post-update-btn",
    actionLabel: "Post Update",
    dialogTitle: "Post Update",
    publicNoteKind: getIncidentPublicNoteKind({
      incidentId: modelId,
      isNotifyingByDefault: notifyStatusPageSubscribersByDefault,
      isPrivate: isPrivate,
    }),
    privateNoteKind: getIncidentPrivateNoteKind({
      incidentId: modelId,
    }),
    onPosted: refreshFeed,
  });

  // Programmatic overview tab jumps (e.g. from AI header notice, Video Call card, or Remediation links).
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

  const handleViewAIInvestigation: () => void = useCallback((): void => {
    switchOverviewTabAndRun("Telemetry & AI", () => {
      scrollToAIInvestigationPanel();
    });
  }, [switchOverviewTabAndRun]);

  const handleReviewCallSummary: (callId: string) => void = useCallback(
    (callId: string): void => {
      switchOverviewTabAndRun("Telemetry & AI", () => {
        scrollToCallSummary(callId);
      });
    },
    [switchOverviewTabAndRun],
  );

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

  const fetchData: (options: FetchDataOptions) => Promise<void> = async (
    options: FetchDataOptions,
  ): Promise<void> => {
    // The incident this fetch was started for, captured with this render.
    const requestedModelId: string = modelIdString;

    if (requestedModelId !== currentModelIdRef.current) {
      // A card rendered for the incident the reader already left.
      return;
    }

    fetchGenerationRef.current++;
    const generation: number = fetchGenerationRef.current;

    try {
      // Independent reads: fetch them together instead of one after another.
      const [incidentTimelines, incidentStates, incident]: [
        ListResult<IncidentStateTimeline>,
        Array<IncidentState> | null,
        Incident | null,
      ] = await Promise.all([
        ModelAPI.getList<IncidentStateTimeline>({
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
        }),
        /*
         * The project's states: on a first load, through the cache, and
         * handed to the header too (#12443). Nothing this page does changes
         * them, so a refresh after an action keeps the ones it holds.
         */
        options.isBackgroundRefresh
          ? Promise.resolve(null)
          : IncidentStateUtil.getIncidentStatesToDraw(
              ProjectUtil.getCurrentProjectId(),
            ),
        ModelAPI.getItem<Incident>({
          id: modelId,
          modelType: Incident,
          select: {
            telemetryQuery: true,
            seriesLabels: true,
            isPrivate: true,
            shouldStatusPageSubscribersBeNotifiedOnIncidentCreated: true,
            title: true,
            declaredAt: true,
            // Who Was Told's pace (#12435).
            createdAt: true,
            // "Acknowledged in" also says how long after paging.
            firstPagedAt: true,
            // The Declared tile: how long impact had gone on, and by whom.
            impactStartedAt: true,
            isCreatedAutomatically: true,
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
            incidentNumber: true,
            incidentNumberWithPrefix: true,
            linkedAlertCount: true,
            incidentSeverity: {
              _id: true,
              name: true,
              color: true,
            },
            labels: {
              _id: true,
            },
            postmortemNote: true,
            postmortemDraftWaitingSince: true,
            postmortemStatus: {
              name: true,
              color: true,
            },
          },
        }),
      ]);

      if (generation !== fetchGenerationRef.current) {
        return;
      }

      let telemetryQuery: TelemetryQuery | null = null;

      if (incident?.telemetryQuery) {
        telemetryQuery = JSONFunctions.deserialize(
          incident?.telemetryQuery as any,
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
       * SAME query configs onto all five incidents. Narrow it to this
       * incident's own series so the chart shows the host it is about
       * instead of every host the monitor watches.
       */
      if (telemetryQuery?.metricViewData) {
        // What the line under the charts says they were narrowed to (above).
        setSeriesScopeQueries(telemetryQuery.metricViewData.queryConfigs);

        telemetryQuery = {
          ...telemetryQuery,
          metricViewData:
            MetricSeriesScope.scopeMetricViewDataToSeries({
              metricViewData: telemetryQuery.metricViewData,
              seriesLabels: incident?.seriesLabels as JSONObject | undefined,
            }) || null,
        };
      } else {
        setSeriesScopeQueries(null);
      }

      setSeriesLabels(
        (incident?.seriesLabels as JSONObject | undefined) || null,
      );

      setIsPrivate(incident?.isPrivate === true);
      setNotifyStatusPageSubscribersByDefault(
        PublicNoteSubscriberNotificationDefault.shouldNotifyForIncident(
          incident,
        ),
      );

      setIncidentTitle(incident?.title || undefined);
      setIncidentStartedAt(incident?.declaredAt || undefined);
      setIncidentCreatedAt(incident?.createdAt || undefined);
      setIncidentFirstPagedAt(incident?.firstPagedAt || undefined);
      setIncidentDescription(incident?.description || undefined);
      setIncidentRootCause(incident?.rootCause || undefined);
      setIncidentEvaluationDetails(
        (incident?.evaluationDetails as JSONObject | undefined) || undefined,
      );
      setIncidentImpactStartedAt(incident?.impactStartedAt || undefined);
      setIncidentDeclaredBy({
        probe: incident?.createdByProbe,
        user: incident?.createdByUser,
        isCreatedAutomatically: incident?.isCreatedAutomatically,
      });

      setEventNumber(
        incident?.incidentNumberWithPrefix ||
          (incident?.incidentNumber
            ? "#" + incident.incidentNumber
            : undefined),
      );
      setLinkedAlertCount(
        typeof incident?.linkedAlertCount === "number"
          ? incident.linkedAlertCount
          : 0,
      );

      if (incident?.incidentSeverity) {
        setSeverity({
          id: incident.incidentSeverity.id?.toString(),
          name: incident.incidentSeverity.name || "Unknown",
          color: incident.incidentSeverity.color || Black,
        });
      } else {
        setSeverity(undefined);
      }

      setHasPostmortemNote(Boolean(incident?.postmortemNote?.trim()));
      setIsPostmortemDraftWaitingForCallTranscript(
        Boolean(incident?.postmortemDraftWaitingSince),
      );
      setPostmortemStatus(
        incident?.postmortemStatus?.name
          ? {
              name: incident.postmortemStatus.name,
              color: incident.postmortemStatus.color,
            }
          : undefined,
      );

      setTelemetryQuery(telemetryQuery);
      setIncidentLabels(incident?.labels);
      if (incidentStates) {
        setIncidentStates(incidentStates);
      }
      setIncidentStateTimeline(
        incidentTimelines.data as IncidentStateTimeline[],
      );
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

  /*
   * Retry and Resend of the 'created' notification write its status: offered
   * only to whoever may update the incident and that column, as the notes
   * feed offers a note's. The server refuses everyone else anyway.
   */
  const incidentModelForPermissions: Incident = new Incident();
  const canSendCreatedNotificationAgain: boolean =
    PermissionGate.check(
      incidentModelForPermissions,
      ModelAction.Update,
      privateRecordOptions,
    ).isAllowed &&
    canWriteNoteColumn({
      model: incidentModelForPermissions,
      column: "subscriberNotificationStatusOnIncidentCreated",
      action: "update",
      held: PermissionGate.getHeldPermissions(privateRecordOptions),
      isMasterAdmin: User.isMasterAdmin(),
    });

  /*
   * Sends the incident-created notification again. Retry after a failure
   * puts it back to Pending, and the server goes on with the subscribers who
   * were not sent it (SubscriberNotificationResend). Resend after a
   * success - and Retry with "every status page" ticked - asks the server to
   * send it to every page again (IncidentCreatedResend), which empties that
   * record in the same write.
   */
  const handleResendNotification: (
    options: ResendNotificationOptions,
  ) => Promise<void> = async (
    options: ResendNotificationOptions,
  ): Promise<void> => {
    setResendNotificationErrorState(null);

    try {
      if (options.isToAllStatusPages) {
        /*
         * The same Pending as Retry - an update must write some column -
         * with the request that makes it reach every page.
         */
        const incident: Incident = new Incident();
        incident._id = modelIdString;
        incident.subscriberNotificationStatusOnIncidentCreated =
          StatusPageSubscriberNotificationStatus.Pending;

        await ModelAPI.createOrUpdate<Incident>({
          model: incident,
          modelType: Incident,
          formType: FormType.Update,
          miscDataProps: IncidentCreatedResend.getMiscDataProps(),
        });
      } else {
        // Reset the notification status to Pending so the worker can pick it up again
        await ModelAPI.updateById({
          id: modelId,
          modelType: Incident,
          data: {
            subscriberNotificationStatusOnIncidentCreated:
              StatusPageSubscriberNotificationStatus.Pending,
            subscriberNotificationStatusMessage:
              IncidentCreatedResend.retryQueuedMessage,
          },
        });
      }

      // Only the details card shows the status, so only it reads again.
      setDetailsRefresher((current: boolean): boolean => {
        return !current;
      });
    } catch (err) {
      setResendNotificationErrorState({
        subjectId: modelIdString,
        value: BaseAPI.getFriendlyMessage(err),
      });
    }
  };

  useEffect(() => {
    return () => {
      fetchGenerationRef.current++;
    };
  }, []);

  useEffect(() => {
    /*
     * A different incident is a first load again. The skeleton is already on
     * screen (loadedModelId still names the previous incident); forget the
     * previous incident's errors while it is. On mount these are no-ops.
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
    return (
      <EventOverviewSkeleton statCount={3} loadingText="Loading incident" />
    );
  }

  if (error) {
    return <ErrorMessage message={error} onRefreshClick={retryFirstLoad} />;
  }

  type GetIncidentStateFunction = () => IncidentState | undefined;

  /*
   * The project's acknowledged state, by name, and every state that counts
   * as acknowledged short of resolved: it and any state placed after it, up
   * to the resolved one (Common/Utils/AcknowledgedState).
   */
  const getAcknowledgeState: GetIncidentStateFunction = ():
    | IncidentState
    | undefined => {
    return (
      AcknowledgedStateUtil.getAcknowledgedState({
        list: StateListType.IncidentState,
        states: incidentStates,
      }) || undefined
    );
  };

  const acknowledgedStateIds: Array<string> =
    AcknowledgedStateUtil.getAcknowledgedUnresolvedStateIds({
      list: StateListType.IncidentState,
      states: incidentStates,
    }).map((stateId: ObjectID) => {
      return stateId.toString();
    });

  /*
   * The project's resolved state, by name, and every state that counts as
   * resolved: it and any state placed after it (Common/Utils/ResolvedState).
   */
  const getResolvedState: GetIncidentStateFunction = ():
    | IncidentState
    | undefined => {
    return (
      ResolvedStateUtil.getResolvedState({
        list: StateListType.IncidentState,
        states: incidentStates,
      }) || undefined
    );
  };

  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.IncidentState,
      states: incidentStates,
    },
  ).map((stateId: ObjectID) => {
    return stateId.toString();
  });

  const acknowledgeState: IncidentState | undefined = getAcknowledgeState();
  const resolvedState: IncidentState | undefined = getResolvedState();

  const timelineDates: Array<EventStateTimelineDate> =
    incidentStateTimeline.map(
      (timeline: IncidentStateTimeline): EventStateTimelineDate => {
        return {
          stateId: timeline.incidentStateId?.toString(),
          startsAt: timeline.startsAt,
        };
      },
    );

  /*
   * One consistent reading of the timeline for all three numbers: time to
   * acknowledge and time to resolve both count to the FIRST such entry (a
   * later reopen does not rewrite them), and the duration runs to the current
   * resolution, or keeps ticking while the incident is open.
   */
  const responseTimes: EventResponseTimes = getEventResponseTimes({
    timelines: timelineDates,
    startedAt: incidentStartedAt,
    acknowledgedStateIds: acknowledgedStateIds,
    resolvedStateIds: resolvedStateIds,
  });

  const durationStartDate: Date | undefined = responseTimes.startedAt;
  const durationEndDate: Date | undefined = getEventEndDateForCurrentState(
    timelineDates,
    resolvedStateIds,
  );

  /*
   * Where the incident stands now - open, acknowledged or resolved - for what
   * the AI card's conversation suggests: nothing offers to acknowledge what
   * is acknowledged, or what to do right now about what is resolved.
   */
  const standing: EventStanding | undefined = getEventStanding({
    timelines: timelineDates,
    acknowledgedStateIds: acknowledgedStateIds,
    resolvedStateIds: resolvedStateIds,
  });

  /*
   * Whether the reader may change the incident's state, as its header's
   * Acknowledge asks it: the conversation asks OneUptime AI to acknowledge
   * it only for a reader who may, since it acts within their permissions
   * (on a private incident, those of their teams that own it).
   */
  const mayChangeState: boolean = PermissionGate.check(
    new IncidentStateTimeline(),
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

  // The monitors it is about, each a link to its page, one under another.
  const getMonitorLinks: (monitors: Array<Monitor>) => ReactElement = (
    monitors: Array<Monitor>,
  ): ReactElement => {
    return (
      <EventFactLinks
        dataTestId="event-monitor-links"
        maxVisible={MAX_HEADER_MONITORS}
        items={monitors.map(
          (monitor: Monitor, index: number): EventFactLinkItem => {
            return {
              key: monitor._id?.toString() || `monitor-${index}`,
              name: monitor.name || translator.translateTerm("Unnamed monitor"),
              route: monitor._id
                ? RouteUtil.populateRouteParams(
                    RouteMap[PageMap.MONITOR_VIEW] as Route,
                    {
                      modelId: new ObjectID(monitor._id.toString()),
                    },
                  )
                : undefined,
            };
          },
        )}
      />
    );
  };

  /*
   * Who runs the response, beside its state and severity: the commander
   * (the project's primary incident role) and the owners, teams first. Both
   * are filled right there in the header - Assign gives the role to a
   * person picked under it, the commander's name hands it on to another
   * (#10195), Add opens the Add owners list - and offered only while the
   * incident is open, to a reader who may give a role, hand one on or add
   * an owner; a resolved one says who held them, or that nobody did.
   */
  const isResolved: boolean = Boolean(durationEndDate);
  const headerFacts: Array<EventStatusFact> = [];

  /*
   * Handing the commander's role on from their name (#10195) is the role
   * row's update, as the roles card's Reassign is (#10191): to a reader who
   * may not, the name is plain text.
   */
  const mayReassignRoles: boolean = roleGates.mayReassign;
  const primaryRole: PrimaryRoleHolding | null =
    getPrimaryRoleHolding(currentRolesSnapshot);
  const mayAssignRoles: boolean = roleGates.mayAssign;
  const commanderFact: EventStatusFact | null = getCommanderFact({
    holding: primaryRole,
    onAssign:
      isResolved || !primaryRole || !mayAssignRoles
        ? undefined
        : async (person: PeoplePickerOption): Promise<void> => {
            const incidentId: string = modelIdString;

            await assignIncidentRole({
              incidentId: new ObjectID(incidentId),
              userId: new ObjectID(person.id),
              roleId: new ObjectID(primaryRole.role.id),
            });

            // Named at once; the roles card's read says the same a moment later.
            setRolesSnapshot(
              (
                current: SubjectValue<EventRolesSnapshot> | null,
              ): SubjectValue<EventRolesSnapshot> | null => {
                if (!current || current.subjectId !== incidentId) {
                  return current;
                }

                return {
                  subjectId: incidentId,
                  value:
                    withRoleGiven({
                      snapshot: current.value,
                      roleId: primaryRole.role.id,
                      person: person,
                    }) || current.value,
                };
              },
            );
            setRolesRefreshToken((token: number): number => {
              return token + 1;
            });
            // A role given is a new feed entry.
            refreshFeed();
          },
    onReassign:
      isResolved || !primaryRole || !mayReassignRoles
        ? undefined
        : async (
            member: EventRoleMember,
            person: PeoplePickerOption,
          ): Promise<void> => {
            const incidentId: string = modelIdString;

            await reassignIncidentRole({
              memberId: new ObjectID(member.memberId!),
              userId: new ObjectID(person.id),
            });

            // Named at once; the roles card's read says the same a moment later.
            setRolesSnapshot(
              (
                current: SubjectValue<EventRolesSnapshot> | null,
              ): SubjectValue<EventRolesSnapshot> | null => {
                if (!current || current.subjectId !== incidentId) {
                  return current;
                }

                return {
                  subjectId: incidentId,
                  value:
                    withRoleReassigned({
                      snapshot: current.value,
                      member: member,
                      person: person,
                    }) || current.value,
                };
              },
            );
            setRolesRefreshToken((token: number): number => {
              return token + 1;
            });
            // A role handed on is a new feed entry.
            refreshFeed();
          },
  });

  if (commanderFact) {
    headerFacts.push(commanderFact);
  }

  const ownersFact: EventStatusFact | null = getOwnersFact({
    owners: owners.owners,
    ownersRoute: RouteUtil.populateRouteParams(
      RouteMap[PageMap.INCIDENT_VIEW_OWNERS] as Route,
      { modelId: modelId },
    ),
    addOwners:
      !isResolved && owners.canAddOwners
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

  if (affectedMonitors && affectedMonitors.length > 0) {
    headerFacts.push({
      label: affectedMonitors.length === 1 ? "Monitor" : "Monitors",
      icon: IconProp.AltGlobe,
      value: getMonitorLinks(affectedMonitors),
    });
  }

  /*
   * A metrics monitor's incident: its telemetry card is the metric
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
              template="Could not refresh this incident. {{error}}"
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
        <ChangeIncidentState
          incidentId={modelId}
          linkedAlertCount={linkedAlertCount}
          eventNumber={eventNumber}
          title={incidentTitle}
          eventStartsAt={durationStartDate}
          severity={severity}
          isPrivate={isPrivate}
          notifyStatusPageSubscribersByDefault={
            notifyStatusPageSubscribersByDefault
          }
          facts={headerFacts}
          secondaryActions={[
            ...passOn.actions,
            ...heroPostUpdate.actions,
            ...getJoinVideoCallActions(videoCalls),
            ...getOpenInChatActions(channelLinks),
          ]}
          aiInvestigationStatus={currentAIInvestigationStatus}
          aiInvestigationSummary={currentAIInvestigationSummary}
          aiInvestigationVerdict={currentAIInvestigationVerdict}
          refreshToken={headerRefreshToken}
          onPostUpdate={
            heroPostUpdate.canPostUpdate
              ? heroPostUpdate.openComposer
              : undefined
          }
          onViewAIInvestigation={handleViewAIInvestigation}
          // What this page read, so the header reads neither again (#12443).
          states={incidentStates}
          stateTimeline={incidentStateTimeline}
          labels={incidentLabels}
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
        {heroPostUpdate.dialog}
      </div>

      <EventStatBar
        columns={linkedAlertCount > 0 ? 4 : 3}
        ariaLabel="Incident response times"
        className="mb-5"
      >
        {/*
         * The response as a line from left to right: when it was declared
         * (and how long impact had gone on, when somebody recorded it), then
         * how long until it was acknowledged and resolved. How long it has
         * lasted is the header's, beside its state: said once.
         */}
        <EventStatTile
          variant="segment"
          label="Declared"
          icon={IconProp.Calendar}
          value={
            incidentStartedAt ? (
              <EventStartTileValue startedAt={incidentStartedAt} />
            ) : undefined
          }
          note={getImpactBeforeStartText(
            {
              impactStartedAt: incidentImpactStartedAt,
              startedAt: incidentStartedAt,
            },
            translator,
          )}
          description={getEventStartedByText(
            incidentDeclaredBy || {},
            translator,
          )}
        />
        <EventStatTile
          variant="segment"
          label={translator.translateTemplate("{{stateName}} in", {
            stateName: recordNameInSentence(
              StateListType.IncidentState,
              acknowledgeState?.name || "Acknowledged",
            ),
          })}
          icon={IconProp.Check}
          value={getTimeToStateText(
            {
              stateList: StateListType.IncidentState,
              startedAt: responseTimes.startedAt,
              reachedAt: responseTimes.acknowledgedAt,
              stateName: acknowledgeState?.name,
              fallbackStateName: "Acknowledged",
            },
            translator,
          )}
          note={getAcknowledgedAfterPagingText(
            {
              firstPagedAt: incidentFirstPagedAt,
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
              StateListType.IncidentState,
              resolvedState?.name || "Resolved",
            ),
          })}
          icon={IconProp.CheckCircle}
          value={getTimeToStateText(
            {
              stateList: StateListType.IncidentState,
              startedAt: responseTimes.startedAt,
              reachedAt: responseTimes.resolvedAt,
              stateName: resolvedState?.name,
              fallbackStateName: "Resolved",
            },
            translator,
          )}
          description={formatDate(responseTimes.resolvedAt)}
        />
        {linkedAlertCount > 0 && (
          <EventStatTile
            variant="segment"
            label="Linked Alerts"
            icon={IconProp.Link}
            value={linkedAlertCount.toString()}
            note={
              <AppLink
                className="text-indigo-600 hover:underline"
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.INCIDENT_VIEW_ALERTS] as Route,
                  { modelId: modelId },
                )}
              >
                <span>{translator.translateText("View linked alerts")}</span>
              </AppLink>
            }
          />
        )}
      </EventStatBar>

      {isResolved ? (
        <IncidentPostmortemPromptCard
          incidentId={modelId}
          hasPostmortemNote={hasPostmortemNote}
          postmortemStatusName={postmortemStatus?.name}
          postmortemStatusColor={postmortemStatus?.color}
          isDraftWaitingForCallTranscript={
            isPostmortemDraftWaitingForCallTranscript
          }
        />
      ) : null}

      <Tabs
        label="Incident sections"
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
                   * Lead with what happened - the incident's description and,
                   * once somebody knows it, its root cause - followed directly
                   * by the live timeline feed so responders at 3am never scroll
                   * past telemetry and secondary cards to read or post updates.
                   */}
                  <EventWhatHappenedCard<Incident>
                    modelType={Incident}
                    modelId={modelId}
                    description={incidentDescription}
                    rootCause={incidentRootCause}
                    evaluationDetails={incidentEvaluationDetails}
                    statusPageRecord="incident"
                    onSaved={() => {
                      refreshData();
                      // An edited root cause is a new feed entry.
                      refreshFeed();
                    }}
                  />

                  <IncidentFeedElement
                    incidentId={modelId}
                    refreshToken={feedRefreshToken}
                    notifyStatusPageSubscribersByDefault={
                      notifyStatusPageSubscribersByDefault
                    }
                    isPrivate={isPrivate}
                    // Execute On-Call Policy follows where the incident stands.
                    standing={standing}
                  />
                </div>

                <div className="min-w-0 xl:col-span-1">
                  {/*
                   * One unified Affected Resources card: the monitors (and the
                   * status it holds them in), services, infrastructure, SLOs,
                   * plus the triggered series labels and copyable debug
                   * commands when a grouped metric monitor raised it.
                   */}
                  <CardModelDetail<Incident>
                    name="Affected Resources"
                    cardProps={{
                      title: "Affected Resources",
                      description:
                        "Monitors, services, infrastructure and SLOs this incident affects.",
                      headerLayout: "stacked",
                      // Where the Remediation card's "Go to Affected Resources" lands.
                      id: AFFECTED_RESOURCES_PLACE_ID,
                    }}
                    createEditModalWidth={ModalWidth.Medium}
                    isEditable={true}
                    editButtonText="Edit"
                    onSaveSuccess={() => {
                      refreshFeed();
                    }}
                    onBeforeUpdate={onBeforeIncidentAffectedResourcesUpdate}
                    formFields={getIncidentAffectedResourcesFormFields()}
                    modelDetailProps={{
                      showDetailsInNumberOfColumns: 1,
                      style: DetailStyle.Compact,
                      modelType: Incident,
                      id: "model-detail-incident-affected-resources",
                      onItemLoaded: (item: Incident): void => {
                        // The header's "Monitor(s)" fact, from the row this card already reads.
                        setAffectedMonitorsState({
                          subjectId: modelIdString,
                          value: item.monitors || [],
                        });
                      },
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
                          getElement: (item: Incident): ReactElement => {
                            return (
                              <AffectedResourcesDisplay
                                monitors={item.monitors || []}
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
                        /*
                         * What its Edit asks under the monitors, shown with them:
                         * the status the incident puts its monitors in while it is
                         * open - what their status pages show. Left out while the
                         * incident has no monitor, as the Edit leaves it out.
                         */
                        {
                          field: {
                            changeMonitorStatusTo: {
                              name: true,
                              color: true,
                            },
                          },
                          title: "Change Monitor Status to",
                          fieldType: FieldType.Entity,
                          showIf: (item: Incident): boolean => {
                            return (item.monitors || []).length > 0;
                          },
                          getElement: (item: Incident): ReactElement => {
                            return (
                              <ChangeMonitorStatusToElement
                                monitorStatus={item.changeMonitorStatusTo}
                              />
                            );
                          },
                        },
                        /*
                         * Whether the incident pauses its monitors' checks while it
                         * is open (#11141), as its Edit asks it. Only for an incident
                         * declared by hand with monitors: one OneUptime declared
                         * pauses nothing.
                         */
                        {
                          field: {
                            pauseMonitoring: true,
                          },
                          title: "Pause Monitoring",
                          fieldType: FieldType.Boolean,
                          showIf: (item: Incident): boolean => {
                            return (
                              (item.monitors || []).length > 0 &&
                              item.isCreatedAutomatically !== true
                            );
                          },
                          getElement: (item: Incident): ReactElement => {
                            return (
                              <BooleanValue
                                value={item.pauseMonitoring !== false}
                                dataTestId="incident-affected-resources-pause-monitoring"
                              />
                            );
                          },
                        },
                      ],
                      selectMoreFields: {
                        isCreatedAutomatically: true,
                      },
                      modelId: modelId,
                    }}
                  >
                    <IncidentAffectedResources
                      incidentId={modelId}
                      seriesLabels={seriesLabels}
                      hideCard={true}
                    />
                  </CardModelDetail>

                  {/*
                   * The security case behind the incident, and the open cases naming
                   * what it affects - under what it affects. Nothing at all for an
                   * incident Security Events has nothing to say about, or for whoever
                   * may not read security cases.
                   */}
                  <IncidentSecurityCard
                    incidentId={modelId}
                    headerLayout="stacked"
                    refreshToken={feedRefreshToken}
                  />

                  <EventVideoCallsCard
                    kind={VideoCallEventKind.Incident}
                    eventId={modelId}
                    calls={videoCalls.calls}
                    hasLoaded={videoCalls.hasLoaded}
                    error={videoCalls.error}
                    onRetry={videoCalls.refresh}
                    onReviewCallSummary={handleReviewCallSummary}
                    onChanged={() => {
                      videoCalls.refresh();
                      // A started call is a new feed entry.
                      refreshFeed();
                    }}
                  />

                  {/*
                   * Who is in the incident's own channel, beside its call: where its
                   * responders talk. Only for an incident with a channel of its own.
                   */}
                  <RecordChannelMembersCard
                    recordType={WorkspaceChannelRecordType.Incident}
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
                    recordType={FormTargetType.Incident}
                    recordId={modelId}
                    onChanged={refreshFeed}
                  />

                  {/*
                   * Who was told about the incident, by what, and what failed, as
                   * it happened (#7075): read again while it is open, and when the
                   * page does something that tells people.
                   */}
                  <WhoWasToldCard
                    recordKind={OnCallTestPageRecordKind.Incident}
                    recordId={modelId}
                    isLive={standing !== EventStanding.Resolved}
                    recordCreatedAt={incidentCreatedAt}
                    refreshToken={feedRefreshToken}
                  />

                  {/* Incident View  */}
                  <CardModelDetail<Incident>
                    name="Incident Details"
                    cardProps={{
                      title: "Incident Details",
                      description: "Key facts about this incident.",
                      headerLayout: "stacked",
                    }}
                    isEditable={true}
                    editButtonText="Edit"
                    refresher={detailsRefresher}
                    onSaveSuccess={() => {
                      // refresh page-level state (title/severity pills) shown in the header above.
                      refreshData();
                      refreshFeed();
                    }}
                    formFields={[
                      {
                        field: {
                          title: true,
                        },
                        title: "Incident Title",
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
                        required: true,
                        placeholder: "Incident Severity",
                      },
                      getLabelsFormField<Incident>(),
                    ]}
                    modelDetailProps={{
                      selectMoreFields: {
                        incidentNumberWithPrefix: true,
                        subscriberNotificationStatusMessage: true,
                      },
                      showDetailsInNumberOfColumns: 1,
                      style: DetailStyle.Compact,
                      modelType: Incident,
                      id: "model-detail-incidents",
                      /*
                       * When it was declared, and by whom, is the stat bar's
                       * Declared tile: said once, beside how long the response took.
                       */
                      fields: [
                        {
                          field: {
                            onCallDutyPolicies: {
                              name: true,
                              _id: true,
                            },
                          },
                          title: "On-Call Policies",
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
                            subscriberNotificationStatusOnIncidentCreated: true,
                          },
                          title: "Subscriber Notification Status",
                          fieldType: FieldType.Element,
                          getElement: (item: Incident): ReactElement => {
                            return (
                              <div>
                                <SubscriberNotificationStatus
                                  status={
                                    item.subscriberNotificationStatusOnIncidentCreated
                                  }
                                  subscriberNotificationStatusMessage={
                                    item.subscriberNotificationStatusMessage
                                  }
                                  statusText={
                                    IncidentCreatedRenotify.isHiddenFromStatusPagesSkip(
                                      {
                                        status:
                                          item.subscriberNotificationStatusOnIncidentCreated,
                                        message:
                                          item.subscriberNotificationStatusMessage,
                                      },
                                    )
                                      ? IncidentCreatedRenotify.hiddenFromStatusPagesLabel
                                      : undefined
                                  }
                                  /*
                                   * Only for whoever may send it again - it writes
                                   * the notification's status. A viewer is offered
                                   * neither Resend nor Retry, as in the notes feed.
                                   */
                                  onResendNotification={
                                    canSendCreatedNotificationAgain
                                      ? (
                                          options: ResendNotificationOptions,
                                        ) => {
                                          handleResendNotification(
                                            options,
                                          ).catch((err: Error) => {
                                            setResendNotificationErrorState({
                                              subjectId: modelIdString,
                                              value:
                                                BaseAPI.getFriendlyMessage(err),
                                            });
                                          });
                                        }
                                      : undefined
                                  }
                                  /*
                                   * Resend after a success, Retry after a failure,
                                   * each confirmed with who it reaches now: the
                                   * pages of the incident's current scope - for a
                                   * Retry, without the pages already sent it in
                                   * full, which it skips - or that it reaches no
                                   * one.
                                   */
                                  resendConfirmation={
                                    canSendCreatedNotificationAgain
                                      ? {
                                          resendDescription:
                                            SubscriberNotificationResendCopy.incidentCreatedResendDescription,
                                          retryDescription:
                                            SubscriberNotificationResendCopy.incidentCreatedRetryDescription,
                                          retryStartsOverDescription:
                                            SubscriberNotificationResendCopy.incidentCreatedRetryStartsOverDescription,
                                          retryToAllStatusPagesLabel:
                                            SubscriberNotificationResendCopy.incidentCreatedRetryToAllStatusPagesLabel,
                                          retryToAllStatusPagesDescription:
                                            SubscriberNotificationResendCopy.incidentCreatedResendToAllStatusPagesDescription,
                                          audience: (
                                            <SubscriberAudienceSummary
                                              request={{ incidentId: modelId }}
                                              dataTestId="incident-created-resend-audience"
                                              saysWhenNobodyIsNotified={true}
                                            />
                                          ),
                                          retryAudience: (
                                            <SubscriberAudienceSummary
                                              request={{
                                                incidentId: modelId,
                                                excludeStatusPagesNotifiedOnCreation:
                                                  true,
                                              }}
                                              dataTestId="incident-created-retry-audience"
                                              saysWhenNobodyIsNotified={true}
                                            />
                                          ),
                                        }
                                      : undefined
                                  }
                                />
                                {resendNotificationError ? (
                                  <p
                                    role="alert"
                                    className="mt-1.5 text-xs text-red-600"
                                  >
                                    <ErrorSentence
                                      template="Could not resend notifications: {{error}}"
                                      error={resendNotificationError}
                                    />
                                  </p>
                                ) : (
                                  <></>
                                )}
                              </div>
                            );
                          },
                        },
                        /*
                         * The status pages this incident is limited to, read only;
                         * it is changed on the Settings tab. The pages are read by
                         * the element itself: this card already reads two lists.
                         */
                        {
                          field: {
                            isScopedToStatusPages: true,
                          },
                          title: IncidentStatusPageScopeCopy.overviewFieldTitle,
                          fieldType: FieldType.Element,
                          getElement: (item: Incident): ReactElement => {
                            return (
                              <IncidentStatusPageScopeView
                                isScopedToStatusPages={
                                  item.isScopedToStatusPages
                                }
                                incidentId={modelId}
                                editRoute={RouteUtil.populateRouteParams(
                                  RouteMap[
                                    PageMap.INCIDENT_VIEW_SETTINGS
                                  ] as Route,
                                  { modelId: modelId },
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
                          getElement: (item: Incident): ReactElement => {
                            return (
                              <LabelsElement labels={item["labels"] || []} />
                            );
                          },
                        },
                        {
                          field: {
                            incidentNumber: true,
                            incidentNumberWithPrefix: true,
                          },
                          title: "Incident Number",
                          fieldType: FieldType.Element,
                          getElement: (item: Incident): ReactElement => {
                            if (!item.incidentNumber) {
                              return <EmptyValue />;
                            }

                            return (
                              <span className="text-sm font-semibold text-gray-900">
                                {item.incidentNumberWithPrefix ||
                                  "#" + item.incidentNumber}
                              </span>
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
                      ],
                      modelId: modelId,
                    }}
                  />

                  {/*
                   * The project's own measurements - time to mitigate, say - worked
                   * out for this incident, under its other facts. Drawn only when
                   * the project shows some on incident pages.
                   */}
                  <EventMeasurementsCard
                    source={INCIDENT_EVENT_MEASUREMENTS}
                    eventId={modelId}
                    isEventOver={Boolean(durationEndDate)}
                    refreshKey={getEventMeasurementRefreshKey({
                      timeline: incidentStateTimeline,
                      times: [incidentStartedAt],
                    })}
                    headerLayout="stacked"
                  />

                  <IncidentMemberRoleAssignment
                    incidentId={modelId}
                    headerLayout="stacked"
                    /*
                     * The header names the commander from what this card reads, and
                     * follows a change made here at once: no read of its own. A
                     * commander given in the header makes it read again.
                     */
                    onRolesLoaded={onRolesLoaded}
                    refreshToken={rolesRefreshToken}
                    onMemberChange={async () => {
                      // A member change is also a new feed entry.
                      refreshFeed();
                    }}
                  />

                  <OverviewCustomFields
                    modelId={modelId}
                    modelType={Incident}
                    customFieldType={IncidentCustomField}
                    resourceName="Incident"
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
                  subjectType="incident"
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
                 * ClickHouse reads, and its summary (#12429).
                 */}
                <MountWhenTabOpened>
                  <InvestigationPanel
                    subjectType="incident"
                    subjectId={modelId}
                    onStatusChange={onAIInvestigationStatusChange}
                    onReportSummaryChange={onAIInvestigationReportSummaryChange}
                    onVerdictChange={onAIInvestigationVerdictChange}
                    onAnalysisAvailable={refreshFeedAfterAnalysisAvailable}
                    // Nothing is tried again on a resolved incident.
                    isRecordResolved={standing === EventStanding.Resolved}
                    renderConversation={(
                      slot: InvestigationConversationSlot,
                    ) => {
                      return (
                        <InvestigationConversation
                          subjectType="incident"
                          subjectId={modelId}
                          investigationStage={slot.investigationStage}
                          fold={slot.fold}
                          standing={standing}
                          mayChangeState={mayChangeState}
                        />
                      );
                    }}
                    renderCallSummaries={() => {
                      return (
                        <CallSummarySection
                          incidentId={modelId}
                          calls={videoCalls.calls as Array<IncidentVideoCall>}
                          onChanged={() => {
                            videoCalls.refresh();
                            // A root cause used from the call is a new feed entry.
                            refreshFeed();
                          }}
                        />
                      );
                    }}
                  />

                  {isMetricSnapshot && telemetryQuery ? (
                    /*
                     * A metrics monitor's incident: the metrics it watched, to
                     * investigate right here - any time range, the ones around the
                     * incident first, any other metric - with its moments marked
                     * on the charts, and the other tabs on the same time range.
                     */
                    <EventMetricInvestigationPanel
                      telemetryQuery={telemetryQuery}
                      evaluationWindow={telemetrySnapshotWindow}
                      seriesSummary={seriesSummary}
                      seriesLabels={seriesLabels}
                      subject={EventMetricSubject.Incident}
                      eventId={modelIdString}
                      startedAt={responseTimes.startedAt}
                      endedAt={durationEndDate}
                      impactStartedAt={incidentImpactStartedAt}
                      stateTimeline={timelineDates}
                      states={incidentStates}
                      stateList={StateListType.IncidentState}
                    />
                  ) : (
                    <></>
                  )}

                  {telemetryQuery && !isMetricSnapshot && (
                    /*
                     * A logs, traces or exceptions monitor's incident: what its query
                     * finds, over the window the monitor evaluated or any range
                     * around the incident the reader picks, with the other signals on
                     * tabs that follow the same range.
                     */
                    <TelemetrySnapshotPanel
                      telemetryQuery={telemetryQuery}
                      snapshotWindow={telemetrySnapshotWindow}
                      seriesSummary={seriesSummary}
                      eventNoun="incident"
                      subject={EventMetricSubject.Incident}
                      startedAt={responseTimes.startedAt}
                      endedAt={durationEndDate}
                    />
                  )}

                  <MonitorSummarySnapshotCard incidentId={modelId} />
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
                  <EntityRunbooks incidentId={modelId} hideIfEmpty={false} />
                </MountWhenTabOpened>
              </div>
            ),
          },
        ]}
      />
    </div>
  );
};

export default IncidentView;
