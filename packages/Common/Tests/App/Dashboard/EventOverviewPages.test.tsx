import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { searchThroughGetList } from "./AffectedResourceSearchFake";

/*
 * The incident and alert overview pages, rendered for real with every heavy
 * card stubbed. What is under test is the page itself: the first load, the
 * background refresh that must never unmount a card, moving to another event
 * on the same route (the page is not remounted, so nothing of the previous
 * event may leak into the next), what it hands the header for its strip of
 * states, the header facts and AI summary it assembles, and the order of the
 * cards.
 */

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
// The header's Assign gives the commander with a create.
const createMock: MockFunction = getJestMockFunction();
// The owners hook's own read again, which the header's Add owners asks for.
const refreshOwnersMock: MockFunction = getJestMockFunction();

const recordedProps: Record<string, Array<Record<string, unknown>>> = {};
const mountCounts: Record<string, number> = {};

/*
 * Function declarations, so they are hoisted along with the jest.mock calls
 * that use them. Everything they touch is dereferenced lazily, at render
 * time, after the module's consts are initialised.
 */
function recordProps(key: string, props: Record<string, unknown>): void {
  if (!recordedProps[key]) {
    recordedProps[key] = [];
  }

  recordedProps[key]!.push(props);
}

/*
 * What the owners hook answers: nothing read yet unless a test hands it
 * owners. Read at render time, after the module has set it.
 */
function currentOwnersState(options: Record<string, unknown>): {
  owners: Array<ResourceOwnerEntry> | undefined;
  error: string;
  canAddOwners: boolean;
  target: Record<string, unknown>;
  refresh: () => Promise<void>;
} {
  return {
    owners: ownersAnswer,
    error: "",
    canAddOwners: mayAddOwners,
    // The record's owner tables, as the hook hands them on.
    target: options,
    refresh: (): Promise<void> => {
      refreshOwnersMock();
      return Promise.resolve();
    },
  };
}

function stubModule(key: string): {
  __esModule: boolean;
  default: (props: Record<string, unknown>) => ReactElement;
} {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      recordProps(key, props);

      React.useEffect(() => {
        mountCounts[key] = (mountCounts[key] || 0) + 1;
      }, []);

      return React.createElement("div", { "data-testid": `stub-${key}` });
    },
  };
}

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

/*
 * The picker asks one route for every kind (POST /affected-resources/search).
 * It is answered from this suite's getList store, kind by kind, as the
 * server reads each kind (AffectedResourceSearchFake).
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourceSearchApi",
  () => {
    return {
      __esModule: true,
      searchAffectedResources: (query: unknown): Promise<unknown> => {
        return searchThroughGetList((args: unknown) => {
          return getListMock(args) as never;
        })(query as never);
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>) => {
        return updateByIdMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>) => {
        return createOrUpdateMock(...args);
      },
      create: (...args: Array<unknown>) => {
        return createMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      recordProps(`CardModelDetail:${props["name"] as string}`, props);

      return React.createElement(
        "div",
        {
          "data-testid": `stub-card-${props["name"] as string}`,
        },
        props["children"] as ReactNode,
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: {
        to?: { toString: () => string };
        children: ReactNode;
        className?: string;
      }): ReactElement => {
        return React.createElement(
          "a",
          { href: props.to?.toString(), className: props.className },
          props.children,
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/ChangeState",
  () => {
    return stubModule("ChangeIncidentState");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Alert/ChangeState",
  () => {
    return stubModule("ChangeAlertState");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationPanel",
  () => {
    const stub: ReturnType<typeof stubModule> =
      stubModule("InvestigationPanel");

    return {
      ...stub,
      // The card's own anchor, which the header's "View report" goes to.
      default: (props: Record<string, unknown>): ReactElement => {
        return React.createElement(
          "div",
          { id: "ai-investigation", tabIndex: -1 },
          stub.default(props),
        );
      },
    };
  },
);
/*
 * Until "Telemetry & AI" is opened, the header's AI status comes from its
 * own read (#12512); the AI card mounts with its tab.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationHeaderReader",
  () => {
    return stubModule("InvestigationHeaderReader");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentFeed",
  () => {
    return stubModule("Feed");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Alert/AlertFeed",
  () => {
    return stubModule("Feed");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/AffectedResources",
  () => {
    return stubModule("SeriesResource");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/AffectedResources",
  () => {
    return stubModule("SeriesResource");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSummarySnapshotCard",
  () => {
    return stubModule("MonitorSummary");
  },
);
/*
 * A form submission's follow-up, which reads its own route
 * (FormFollowUpRecordCard.test.tsx draws it): nothing on these records.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FollowUp/FormFollowUpRecordCard",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Runbook/EntityRunbooks",
  () => {
    return stubModule("Runbooks");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/VideoCall/EventVideoCallsCard",
  () => {
    return stubModule("VideoCall");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentMemberRoleAssignment",
  () => {
    return stubModule("Roles");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CustomFields/OverviewCustomFields",
  () => {
    return stubModule("CustomFields");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Measurement/EventMeasurementsCard",
  () => {
    return stubModule("Measurements");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/TelemetryCompanionSignalTabs",
  () => {
    return stubModule("Telemetry");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Logs/LogsViewer",
  () => {
    return stubModule("LogsViewer");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TracesViewer",
  () => {
    return stubModule("TracesViewer");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricView",
  () => {
    return stubModule("MetricView");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/ExceptionsViewer",
  () => {
    return stubModule("ExceptionsViewer");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesDisplay",
  () => {
    return stubModule("AffectedResourcesDisplay");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesPicker",
  () => {
    return {
      ...stubModule("AffectedResourcesPicker"),
      isAffectedResourcesPayload: (): boolean => {
        return false;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationStatus",
  () => {
    return stubModule("SubscriberNotificationStatus");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallPolicies",
  () => {
    return stubModule("OnCallPolicies");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/User/User",
  () => {
    return stubModule("User");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Monitor",
  () => {
    return {
      __esModule: true,
      default: (props: { monitor: { name?: string } }): ReactElement => {
        return React.createElement(
          "span",
          { "data-testid": "monitor-element" },
          props.monitor.name,
        );
      },
    };
  },
);
/*
 * The owners the header names come from their own hook (tested in
 * EventOwnersHook.test.tsx); here a test says what it answers, and the hook
 * records what it was asked for.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/EventView/useEventOwners",
  () => {
    return {
      __esModule: true,
      default: (options: Record<string, unknown>): unknown => {
        recordProps("useEventOwners", options);
        return currentOwnersState(options);
      },
    };
  },
);
// What happened is its own card (EventWhatHappenedCard.test.tsx).
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventWhatHappenedCard",
  () => {
    return stubModule("WhatHappened");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AlertEpisode/AlertEpisode",
  () => {
    return {
      __esModule: true,
      default: (props: { alertEpisode: { title?: string } }): ReactElement => {
        return React.createElement(
          "span",
          { "data-testid": "episode-element" },
          props.alertEpisode.title,
        );
      },
    };
  },
);

import IncidentView from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Index";
import AlertView from "../../../../App/FeatureSet/Dashboard/src/Pages/Alerts/View/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import {
  AI_INVESTIGATION_OPEN_REPORT_EVENT,
  AI_INVESTIGATION_PANEL_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/AIInvestigationStatus";
import { EventStatusFact } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import { ResourceOwnerEntry } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerEntry";
import { EventRolesSnapshot } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventPeople";
import { EventOpenedBy } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventStateSteps";
import { EventAddOwners } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventPeopleFacts";
import IncidentMember from "../../../Models/DatabaseModels/IncidentMember";
import ProjectUtil from "../../../UI/Utils/Project";
import ModelListCache from "../../../UI/Utils/ModelListCache";

// The project a role is given in: the header's Assign writes it on the row.
const ASSIGN_PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
import {
  PeoplePickerKind,
  PeoplePickerOption,
} from "../../../UI/Components/PeoplePicker/PeoplePickerTypes";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";
import AlertOwnerTeam from "../../../Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "../../../Models/DatabaseModels/AlertOwnerUser";
import Team from "../../../Models/DatabaseModels/Team";
import UserModel from "../../../Models/DatabaseModels/User";
import IconProp from "../../../Types/Icon/IconProp";
import Name from "../../../Types/Name";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import AlertVideoCall from "../../../Models/DatabaseModels/AlertVideoCall";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import Label from "../../../Models/DatabaseModels/Label";
import IncidentVideoCall from "../../../Models/DatabaseModels/IncidentVideoCall";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import DataAlert from "../../../Models/DatabaseModels/DataAlert";
import Probe from "../../../Models/DatabaseModels/Probe";
import Service from "../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import AIRunHumanVerdict from "../../../Types/AI/AIRunHumanVerdict";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import Route from "../../../Types/API/Route";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import StatusPageSubscriberNotificationStatus from "../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import IncidentCreatedResend from "../../../Types/StatusPage/IncidentCreatedResend";
import ModelForm, {
  FormType,
  ModelField,
} from "../../../UI/Components/Forms/ModelForm";
import { ModalWidth } from "../../../UI/Components/Modal/Modal";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Includes from "../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import SubscriberNotificationResendCopy from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationResendCopy";
import { DetailStyle } from "../../../UI/Components/Detail/Detail";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import User from "../../../UI/Utils/User";
import Permission from "../../../Types/Permission";
import {
  ALERT_EVENT_MEASUREMENTS,
  EventMeasurementSource,
  INCIDENT_EVENT_MEASUREMENTS,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/Measurement/EventMeasurements";

const EVENT_ID: string = "11111111-1111-4111-8111-111111111111";
const OTHER_EVENT_ID: string = "22222222-2222-4222-8222-222222222222";
const CREATED_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const ACKNOWLEDGED_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
const RESOLVED_STATE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3";
const MONITOR_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";

const START: Date = new Date("2026-09-14T18:00:00.000Z");

const minutesAfterStart: (minutes: number) => Date = (
  minutes: number,
): Date => {
  return new Date(START.getTime() + minutes * 60 * 1000);
};

const pageProps: PageComponentProps = {
  pageRoute: new Route("/overview"),
  currentProject: null,
  hasPaymentMethod: false,
};

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
}

function createDeferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = (): void => {};
  let reject: (reason: unknown) => void = (): void => {};

  const promise: Promise<T> = new Promise<T>(
    (
      promiseResolve: (value: T) => void,
      promiseReject: (reason: unknown) => void,
    ) => {
      resolve = promiseResolve;
      reject = promiseReject;
    },
  );

  return { promise: promise, resolve: resolve, reject: reject };
}

function propsHistory<T>(key: string): Array<T> {
  return (recordedProps[key] || []) as unknown as Array<T>;
}

// What the incident overview hands the notification status badge.
type ResendStatusProps = {
  onResendNotification: (options: { isToAllStatusPages: boolean }) => void;
};

function latestProps<T>(key: string): T {
  const history: Array<T> = propsHistory<T>(key);

  if (history.length === 0) {
    throw new Error(`${key} was never rendered`);
  }

  return history[history.length - 1]!;
}

interface ListResultShape {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
}

const listResult: (data: Array<unknown>) => ListResultShape = (
  data: Array<unknown>,
): ListResultShape => {
  return { data: data, count: data.length, skip: 0, limit: 10000 };
};

interface ChangeStateProps {
  eventNumber?: string;
  eventStartsAt?: Date;
  // What the strip of states says under its first state, and "after paging".
  openedBy?: EventOpenedBy;
  impactStartedAt?: Date;
  firstPagedAt?: Date;
  isPrivate?: boolean;
  severity?: { name: string; color: Color };
  facts?: Array<EventStatusFact>;
  aiInvestigationStatus?: AIRunStatus | null;
  aiInvestigationSummary?: string | null;
  aiInvestigationVerdict?: AIRunHumanVerdict | null;
  onActionComplete: () => void | Promise<void>;
  // What the page read, handed down so the header reads neither (#12443).
  states?: Array<IncidentState | AlertState>;
  stateTimeline?: Array<IncidentStateTimeline | AlertStateTimeline>;
  // Its labels: a state may be only for others (#13775).
  labels?: Array<Label>;
}

/*
 * The AI card's, and the header's own read's (#12512): the page hands both
 * the same callbacks.
 */
interface InvestigationPanelProps {
  subjectType: string;
  subjectId: ObjectID;
  isRecordResolved?: boolean;
  onStatusChange: (status: AIRunStatus | null) => void;
  onReportSummaryChange: (summary: string | null) => void;
  onVerdictChange: (verdict: AIRunHumanVerdict | null) => void;
  onAnalysisAvailable: (runId: string) => void;
}

// What feeds the header until "Telemetry & AI" is opened.
function headerReader(): InvestigationPanelProps {
  return latestProps<InvestigationPanelProps>("InvestigationHeaderReader");
}

function aiCard(): InvestigationPanelProps {
  return latestProps<InvestigationPanelProps>("InvestigationPanel");
}

interface DetailFieldProps {
  title?: string;
  field?: Record<string, unknown>;
  getElement?: (item: unknown) => ReactElement;
}

interface CardModelDetailProps {
  refresher?: boolean;
  onSaveSuccess?: () => void;
  modelDetailProps: {
    style?: DetailStyle;
    onBeforeFetch?: unknown;
    onItemLoaded?: (item: unknown) => void;
    fields: Array<DetailFieldProps>;
  };
}

interface PageCase {
  noun: "incident" | "alert";
  pageElement: () => ReactElement;
  renderPage: () => RenderResult;
  eventModel: typeof Incident | typeof Alert;
  stateModel: typeof IncidentState | typeof AlertState;
  timelineModel: typeof IncidentStateTimeline | typeof AlertStateTimeline;
  videoCallModel: typeof IncidentVideoCall | typeof AlertVideoCall;
  changeStateKey: string;
  /*
   * The event as the server answers it. Its severity, which the header
   * draws, tells one answer from another: "Critical" unless a test says so.
   */
  buildEvent: (severityName?: string) => Incident | Alert;
  buildStates: () => Array<IncidentState | AlertState>;
  buildTimeline: (
    entries: Array<[string, number]>,
  ) => Array<IncidentStateTimeline | AlertStateTimeline>;
  ownerUserModel: typeof IncidentOwnerUser | typeof AlertOwnerUser;
  ownerTeamModel: typeof IncidentOwnerTeam | typeof AlertOwnerTeam;
  ownerResourceIdField: string;
  detailsCardName: string;
  expectedDetailTitles: Array<string>;
  leftColumnOrder: Array<string>;
  rightColumnOrder: Array<string>;
  // Where the Measurements card reads this kind of event's measurements.
  measurementsSource: EventMeasurementSource;
}

interface StateSpec {
  id: string;
  name: string;
  flag: "isCreatedState" | "isAcknowledgedState" | "isResolvedState";
}

const STATE_SPECS: Array<StateSpec> = [
  { id: CREATED_STATE_ID, name: "Created", flag: "isCreatedState" },
  {
    id: ACKNOWLEDGED_STATE_ID,
    name: "Acknowledged",
    flag: "isAcknowledgedState",
  },
  { id: RESOLVED_STATE_ID, name: "Resolved", flag: "isResolvedState" },
];

const INCIDENT_CASE: PageCase = {
  noun: "incident",
  pageElement: (): ReactElement => {
    return <IncidentView {...pageProps} />;
  },
  renderPage: (): RenderResult => {
    return render(<IncidentView {...pageProps} />);
  },
  eventModel: Incident,
  stateModel: IncidentState,
  timelineModel: IncidentStateTimeline,
  videoCallModel: IncidentVideoCall,
  changeStateKey: "ChangeIncidentState",
  buildEvent: (severityName: string = "Critical"): Incident => {
    const incident: Incident = new Incident();
    incident.id = new ObjectID(EVENT_ID);
    incident.incidentNumber = 42;
    incident.incidentNumberWithPrefix = "INC-42";
    incident.declaredAt = START;
    incident.isPrivate = true;
    incident.seriesLabels = { "host.name": "prod-01" };

    const severity: IncidentSeverity = new IncidentSeverity();
    severity.name = severityName;
    severity.color = new Color("#ef4444");
    incident.incidentSeverity = severity;

    return incident;
  },
  buildStates: (): Array<IncidentState> => {
    return STATE_SPECS.map((spec: StateSpec): IncidentState => {
      const state: IncidentState = new IncidentState();
      state.id = new ObjectID(spec.id);
      state.name = spec.name;
      state[spec.flag] = true;
      return state;
    });
  },
  buildTimeline: (
    entries: Array<[string, number]>,
  ): Array<IncidentStateTimeline> => {
    return entries.map(
      ([stateId, minutes]: [string, number]): IncidentStateTimeline => {
        const timeline: IncidentStateTimeline = new IncidentStateTimeline();
        timeline.incidentStateId = new ObjectID(stateId);
        timeline.startsAt = minutesAfterStart(minutes);
        return timeline;
      },
    );
  },
  ownerUserModel: IncidentOwnerUser,
  ownerTeamModel: IncidentOwnerTeam,
  ownerResourceIdField: "incidentId",
  detailsCardName: "Incident Details",
  // When it was declared, and by whom, stand under the header's first state.
  expectedDetailTitles: [
    "On-Call Policies",
    "Subscriber Notification Status",
    // The status pages the incident is limited to, read only.
    "Status Page Scope",
    "Labels",
    "Incident Number",
    "Incident ID",
  ],
  leftColumnOrder: ["stub-WhatHappened", "stub-Feed"],
  rightColumnOrder: [
    "stub-card-Affected Resources",
    "stub-SeriesResource",
    "stub-VideoCall",
    "stub-card-Incident Details",
    "stub-Measurements",
    "stub-Roles",
    "stub-CustomFields",
  ],
  measurementsSource: INCIDENT_EVENT_MEASUREMENTS,
};

const ALERT_CASE: PageCase = {
  noun: "alert",
  pageElement: (): ReactElement => {
    return <AlertView {...pageProps} />;
  },
  renderPage: (): RenderResult => {
    return render(<AlertView {...pageProps} />);
  },
  eventModel: Alert,
  stateModel: AlertState,
  timelineModel: AlertStateTimeline,
  videoCallModel: AlertVideoCall,
  changeStateKey: "ChangeAlertState",
  buildEvent: (severityName: string = "Critical"): Alert => {
    const alert: Alert = new Alert();
    alert.id = new ObjectID(EVENT_ID);
    alert.alertNumber = 12;
    alert.alertNumberWithPrefix = "ALR-12";
    alert.createdAt = START;
    alert.isPrivate = true;
    alert.seriesLabels = { "host.name": "prod-01" };

    const severity: AlertSeverity = new AlertSeverity();
    severity.name = severityName;
    severity.color = new Color("#ef4444");
    alert.alertSeverity = severity;

    return alert;
  },
  buildStates: (): Array<AlertState> => {
    return STATE_SPECS.map((spec: StateSpec): AlertState => {
      const state: AlertState = new AlertState();
      state.id = new ObjectID(spec.id);
      state.name = spec.name;
      state[spec.flag] = true;
      return state;
    });
  },
  buildTimeline: (
    entries: Array<[string, number]>,
  ): Array<AlertStateTimeline> => {
    return entries.map(
      ([stateId, minutes]: [string, number]): AlertStateTimeline => {
        const timeline: AlertStateTimeline = new AlertStateTimeline();
        timeline.alertStateId = new ObjectID(stateId);
        timeline.startsAt = minutesAfterStart(minutes);
        return timeline;
      },
    );
  },
  ownerUserModel: AlertOwnerUser,
  ownerTeamModel: AlertOwnerTeam,
  ownerResourceIdField: "alertId",
  detailsCardName: "Alert Details",
  /*
   * Who raised it stands under the header's first state, its monitor leads
   * Affected Resources, and its episode is a fact of the header.
   */
  expectedDetailTitles: [
    "Created At",
    "On-Call Policies",
    "Labels",
    "Alert Number",
    "Alert ID",
  ],
  leftColumnOrder: ["stub-WhatHappened", "stub-Feed"],
  rightColumnOrder: [
    "stub-card-Affected Resources",
    "stub-SeriesResource",
    "stub-VideoCall",
    "stub-card-Alert Details",
    "stub-Measurements",
    "stub-CustomFields",
  ],
  measurementsSource: ALERT_EVENT_MEASUREMENTS,
};

// Created, acknowledged at 5m, resolved at 20m, reopened at 60m, acknowledged again at 70m.
const REOPENED_TIMELINE: Array<[string, number]> = [
  [CREATED_STATE_ID, 0],
  [ACKNOWLEDGED_STATE_ID, 5],
  [RESOLVED_STATE_ID, 20],
  [CREATED_STATE_ID, 60],
  [ACKNOWLEDGED_STATE_ID, 70],
];

interface FakeServer {
  timeline: Array<[string, number]>;
  severityName?: string;
}

type ServeFunction = (pageCase: PageCase, server: FakeServer) => void;

const serve: ServeFunction = (pageCase: PageCase, server: FakeServer): void => {
  getListMock.mockImplementation((...args: Array<unknown>) => {
    const request: { modelType: unknown } = args[0] as { modelType: unknown };

    if (request.modelType === pageCase.stateModel) {
      return Promise.resolve(listResult(pageCase.buildStates()));
    }

    if (request.modelType === pageCase.timelineModel) {
      return Promise.resolve(
        listResult(pageCase.buildTimeline(server.timeline)),
      );
    }

    if (request.modelType === pageCase.videoCallModel) {
      return Promise.resolve(listResult([]));
    }

    return Promise.reject(new Error("Unexpected list request"));
  });

  getItemMock.mockImplementation(() => {
    return Promise.resolve(pageCase.buildEvent(server.severityName));
  });

  updateByIdMock.mockImplementation(() => {
    return Promise.resolve(undefined);
  });
};

const countItemReads: () => number = (): number => {
  return getItemMock.mock.calls.length;
};

const factsOf: (pageCase: PageCase) => Array<EventStatusFact> = (
  pageCase: PageCase,
): Array<EventStatusFact> => {
  return latestProps<ChangeStateProps>(pageCase.changeStateKey).facts || [];
};

const factLabelsOf: (pageCase: PageCase) => Array<string> = (
  pageCase: PageCase,
): Array<string> => {
  return factsOf(pageCase).map((fact: EventStatusFact) => {
    return fact.label;
  });
};

// The severity on screen in the header, which came with the row it was read with.
const severityInHeader: (pageCase: PageCase) => string | undefined = (
  pageCase: PageCase,
): string | undefined => {
  return latestProps<ChangeStateProps>(pageCase.changeStateKey).severity?.name;
};

// Every severity the header was ever handed.
const severitiesInHeader: (pageCase: PageCase) => Array<string | undefined> = (
  pageCase: PageCase,
): Array<string | undefined> => {
  return propsHistory<ChangeStateProps>(pageCase.changeStateKey).map(
    (props: ChangeStateProps): string | undefined => {
      return props.severity?.name;
    },
  );
};

type WaitForPageFunction = () => Promise<void>;

/*
 * The page is drawn: its tabs and the header's own read of the AI status,
 * which mounts with the page in "Telemetry & AI" (#12512). The AI card
 * waits for that tab to be opened.
 */
const waitForPage: WaitForPageFunction = async (): Promise<void> => {
  await screen.findByTestId("stub-InvestigationHeaderReader");
  /*
   * The stub counts its mount in a passive effect, which can land after the
   * DOM query resolves on a loaded machine. Wait for it so mount-count
   * assertions never race the effect.
   */
  await waitFor(() => {
    expect(mountCounts["InvestigationHeaderReader"]).toBeGreaterThanOrEqual(1);
  });
};

// Opens "Telemetry & AI": its AI card is drawn the first time (#12512).
async function openTelemetryAndAiTab(): Promise<void> {
  fireEvent.click(screen.getByRole("tab", { name: "Telemetry & AI" }));
  await screen.findByTestId("stub-InvestigationPanel");
  await waitFor(() => {
    expect(mountCounts["InvestigationPanel"]).toBeGreaterThanOrEqual(1);
  });
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let index: number = 0; index < 20; index++) {
      await Promise.resolve();
    }
  });
}

// The id in the URL. Tests move the reader to another event by changing it.
let currentEventId: string = EVENT_ID;

/*
 * Every stub that was ever rendered with `id` in an id prop: its own
 * incidentId / alertId / subjectId / modelId / eventId, or a detail card's
 * modelDetailProps.modelId.
 */
function stubsRenderedWithId(id: string): Array<string> {
  const keys: Array<string> = [];

  for (const key of Object.keys(recordedProps)) {
    const rendersWithId: boolean = (recordedProps[key] || []).some(
      (props: Record<string, unknown>): boolean => {
        const detailProps: Record<string, unknown> | undefined = props[
          "modelDetailProps"
        ] as Record<string, unknown> | undefined;

        return [
          props["incidentId"],
          props["alertId"],
          props["subjectId"],
          props["modelId"],
          props["eventId"],
          detailProps?.["modelId"],
        ].some((value: unknown): boolean => {
          return value instanceof ObjectID && value.toString() === id;
        });
      },
    );

    if (rendersWithId) {
      keys.push(key);
    }
  }

  return keys;
}

type ItemRequestIdFunction = (args: Array<unknown>) => string;

const itemRequestId: ItemRequestIdFunction = (args: Array<unknown>): string => {
  return (args[0] as { id: ObjectID }).id.toString();
};

// What the signed-in user may do; a project member unless a test says so.
let currentPermissions: Array<Permission> = [Permission.ProjectMember];

// What the owners hook answers: not read yet, unless a test says so.
let ownersAnswer: Array<ResourceOwnerEntry> | undefined = undefined;
// Whether the reader may add an owner, as useEventOwners reads the permissions.
let mayAddOwners: boolean = true;

function ownerTeam(name: string, id: string): ResourceOwnerEntry {
  const team: Team = new Team();
  team._id = id;
  team.name = name;
  return { kind: "team", team: team };
}

function ownerPerson(name: string, id: string): ResourceOwnerEntry {
  const user: UserModel = new UserModel();
  user._id = id;
  user.name = new Name(name);
  return { kind: "user", user: user };
}

// The roles card's report: the primary role, held by `holder` or nobody.
function rolesReport(holder: string | null): EventRolesSnapshot {
  return {
    roles: [
      {
        id: "dddddddd-dddd-4ddd-8ddd-ddddddddddd1",
        name: "Incident Commander",
        isPrimaryRole: true,
        icon: IconProp.ShieldCheck,
      },
      {
        id: "dddddddd-dddd-4ddd-8ddd-ddddddddddd2",
        name: "Scribe",
        isPrimaryRole: false,
      },
    ],
    members: holder
      ? [
          {
            roleId: "dddddddd-dddd-4ddd-8ddd-ddddddddddd1",
            userId: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee1",
            name: holder,
            hasProfilePicture: false,
          },
        ]
      : [],
  };
}

type RolesCardProps = {
  id?: string;
  onRolesLoaded: (recordId: string, snapshot: EventRolesSnapshot) => void;
  assignRequest?: { roleId: string; requestId: number } | undefined;
  refreshToken?: number | undefined;
};

type FactValueProps = {
  members?: Array<{ name: string }>;
  onAssign?: (person: PeoplePickerOption) => Promise<void>;
  owners?: Array<ResourceOwnerEntry>;
  addOwners?: EventAddOwners;
  ownersRoute?: Route;
};

function factValueProps(fact: EventStatusFact | undefined): FactValueProps {
  return (fact?.value as ReactElement).props as FactValueProps;
}

function factNamed(
  pageCase: PageCase,
  label: string,
): EventStatusFact | undefined {
  return factsOf(pageCase).find((fact: EventStatusFact): boolean => {
    return fact.label === label;
  });
}

beforeEach(() => {
  currentEventId = EVENT_ID;
  // The project's states are read through the cache (#12443): each test opens a page afresh.
  ModelListCache.invalidateAll();
  currentPermissions = [Permission.ProjectMember];
  ownersAnswer = undefined;
  mayAddOwners = true;
  createMock.mockReset();
  createMock.mockResolvedValue({});
  refreshOwnersMock.mockReset();

  jest
    .spyOn(Navigation, "getLastParamAsObjectID")
    .mockImplementation((): ObjectID => {
      return new ObjectID(currentEventId);
    });
  jest.spyOn(PermissionUtil, "getAllPermissions").mockImplementation(() => {
    return currentPermissions;
  });
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  getItemMock.mockReset();
  updateByIdMock.mockReset();
  createOrUpdateMock.mockReset();

  for (const key of Object.keys(recordedProps)) {
    delete recordedProps[key];
  }

  for (const key of Object.keys(mountCounts)) {
    delete mountCounts[key];
  }

  jest.restoreAllMocks();
});

describe.each([
  ["incident", INCIDENT_CASE],
  ["alert", ALERT_CASE],
])("%s overview page", (_name: string, pageCase: PageCase) => {
  describe("first load", () => {
    test("starts on the skeleton and mounts no card until the data lands", async () => {
      const item: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();

      serve(pageCase, { timeline: REOPENED_TIMELINE });
      getItemMock.mockImplementation(() => {
        return item.promise;
      });

      pageCase.renderPage();

      const skeleton: HTMLElement = screen.getByRole("status");

      expect(skeleton).toHaveTextContent(`Loading ${pageCase.noun}`);
      expect(screen.queryByTestId("stub-InvestigationHeaderReader")).toBeNull();
      expect(mountCounts["InvestigationHeaderReader"]).toBeUndefined();
      expect(document.querySelector(".mt-52")).toBeNull();

      await act(async () => {
        item.resolve(pageCase.buildEvent());
      });

      await waitForPage();

      expect(screen.queryByText(`Loading ${pageCase.noun}`)).toBeNull();
      // Mounted once: the page no longer renders its cards and then unmounts them.
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      expect(mountCounts["Feed"]).toBe(1);
      // The AI card waits for its tab (#12512).
      expect(mountCounts["InvestigationPanel"]).toBeUndefined();
    });

    test("reads the timeline, the states, the video calls and the row in parallel", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const item: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      const pendingLists: Array<Deferred<unknown>> = [];

      getListMock.mockImplementation(() => {
        const deferred: Deferred<unknown> = createDeferred<unknown>();
        pendingLists.push(deferred);
        return deferred.promise;
      });
      getItemMock.mockImplementation(() => {
        return item.promise;
      });

      pageCase.renderPage();

      await waitFor(() => {
        expect(getListMock).toHaveBeenCalledTimes(3);
      });
      expect(getItemMock).toHaveBeenCalledTimes(1);
      expect(
        getListMock.mock.calls.map((call: Array<unknown>): unknown => {
          return (call[0] as { modelType: unknown }).modelType;
        }),
      ).toEqual(
        expect.arrayContaining([
          pageCase.stateModel,
          pageCase.timelineModel,
          pageCase.videoCallModel,
        ]),
      );
    });

    test("a failed first load shows the error with a retry that recovers", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      getItemMock.mockImplementationOnce(() => {
        return Promise.reject(new Error("The database is asleep"));
      });

      pageCase.renderPage();

      expect(
        await screen.findByText("The database is asleep"),
      ).toBeInTheDocument();
      expect(screen.queryByTestId("stub-InvestigationPanel")).toBeNull();

      fireEvent.click(screen.getByTestId("refresh-button"));

      await waitForPage();

      expect(screen.queryByText("The database is asleep")).toBeNull();
    });
  });

  describe("header", () => {
    test("hands the header the row's number, severity, privacy and start: its name is the page's title", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const props: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );

      expect(props).not.toHaveProperty("title");
      expect(props.eventNumber).toBe(
        pageCase.noun === "incident" ? "INC-42" : "ALR-12",
      );
      expect(props.severity?.name).toBe("Critical");
      expect(props.isPrivate).toBe(true);
      expect(props.eventStartsAt).toEqual(START);
    });

    test("says when it started, and who opened it, under its first state alone: no fact repeats either", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      getItemMock.mockImplementation(() => {
        const event: Incident | Alert = pageCase.buildEvent();
        const user: UserModel = new UserModel();
        user.name = new Name("Maya Chen");
        event.createdByUser = user;
        return Promise.resolve(event);
      });

      pageCase.renderPage();
      await waitForPage();

      const header: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );

      expect(header.eventStartsAt).toEqual(START);
      expect(header.openedBy?.user?.name?.toString()).toBe("Maya Chen");
      // Read with the row, before the owners and the roles are.
      expect(factLabelsOf(pageCase)).toEqual([]);
    });

    test("names who owns it beside the state, teams first as the hook orders them", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      ownersAnswer = [
        ownerTeam("Checkout SRE", "ffffffff-ffff-4fff-8fff-fffffffffff1"),
        ownerPerson("Sam Rivera", "ffffffff-ffff-4fff-8fff-fffffffffff2"),
      ];

      pageCase.renderPage();
      await waitForPage();

      // Read for this event, from its own owner tables.
      const options: Record<string, unknown> =
        latestProps<Record<string, unknown>>("useEventOwners");

      expect(options["ownerUserModelType"]).toBe(pageCase.ownerUserModel);
      expect(options["ownerTeamModelType"]).toBe(pageCase.ownerTeamModel);
      expect(options["resourceIdField"]).toBe(pageCase.ownerResourceIdField);
      expect((options["resourceId"] as ObjectID).toString()).toBe(EVENT_ID);

      const owners: EventStatusFact | undefined = factNamed(pageCase, "Owners");

      expect(owners?.icon).toBe(IconProp.Team);

      const rendered: RenderResult = render(<>{owners!.value}</>);

      expect(
        within(rendered.container)
          .getAllByTestId("event-person-name")
          .map((element: HTMLElement): string => {
            return element.textContent || "";
          }),
      ).toEqual(["Checkout SRE", "Sam Rivera"]);
      // A team is drawn as a team, a person as a person.
      expect(
        within(rendered.container)
          .getAllByTestId("event-owner")
          .map((element: HTMLElement): string | null => {
            return element.getAttribute("data-kind");
          }),
      ).toEqual(["team", "user"]);
      // Its own owners page, for the rest and for adding more.
      expect(factValueProps(owners).ownersRoute?.toString()).toContain(
        "/owners",
      );
    });

    test("names no owners until they have been read, and None once they are and there are none", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();

      expect(factLabelsOf(pageCase)).not.toContain("Owners");

      ownersAnswer = [];
      view.rerender(pageCase.pageElement());

      const owners: EventStatusFact | undefined = factNamed(pageCase, "Owners");

      expect(owners).toBeDefined();
      expect(factValueProps(owners).owners).toEqual([]);
      // Open (reopened), so Add owners is offered: to the record's own tables.
      const addOwners: EventAddOwners | undefined =
        factValueProps(owners).addOwners;
      const target: Record<string, unknown> = addOwners!
        .target as unknown as Record<string, unknown>;

      expect(target["ownerUserModelType"]).toBe(pageCase.ownerUserModel);
      expect(target["ownerTeamModelType"]).toBe(pageCase.ownerTeamModel);
      expect(target["resourceIdField"]).toBe(pageCase.ownerResourceIdField);
    });

    test("an owner added from the header reads the owners and the feed again; a refused one only the owners", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      ownersAnswer = [];

      pageCase.renderPage();
      await waitForPage();

      const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
        "Feed",
      ).refreshToken;
      const addOwners: EventAddOwners = factValueProps(
        factNamed(pageCase, "Owners"),
      ).addOwners!;

      await act(async () => {
        await addOwners.onOwnersChanged({ wasAdded: false });
      });

      expect(refreshOwnersMock).toHaveBeenCalledTimes(1);
      expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
        feedTokenBefore,
      );

      await act(async () => {
        await factValueProps(
          factNamed(pageCase, "Owners"),
        ).addOwners!.onOwnersChanged({ wasAdded: true });
      });

      expect(refreshOwnersMock).toHaveBeenCalledTimes(2);
      // The feed says who was added, and by whom.
      expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
        feedTokenBefore + 1,
      );
    });

    test("offers Add owners only to a reader who may add one, open or not", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      ownersAnswer = [
        ownerTeam("Checkout SRE", "ffffffff-ffff-4fff-8fff-fffffffffff1"),
      ];
      mayAddOwners = false;

      pageCase.renderPage();
      await waitForPage();

      const owners: EventStatusFact | undefined = factNamed(pageCase, "Owners");

      // Still named, open as the record is - but nothing to add them with.
      expect(factValueProps(owners).owners).toHaveLength(1);
      expect(factValueProps(owners).addOwners).toBeUndefined();

      const rendered: RenderResult = render(<>{owners!.value}</>);

      expect(
        within(rendered.container).queryByTestId("event-owners-add-more"),
      ).toBeNull();
      expect(within(rendered.container).queryByRole("link")).toBeNull();
      expect(within(rendered.container).queryByRole("button")).toBeNull();
    });

    test("lifts the investigation status, summary and verdict into the header", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      // The header's own read, until "Telemetry & AI" is opened (#12512).
      const reader: InvestigationPanelProps = headerReader();

      expect(reader.subjectType).toBe(pageCase.noun);
      expect(reader.subjectId.toString()).toBe(EVENT_ID);
      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey)
          .aiInvestigationStatus,
      ).toBeNull();

      act(() => {
        reader.onStatusChange(AIRunStatus.Running);
      });

      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey)
          .aiInvestigationStatus,
      ).toBe(AIRunStatus.Running);

      act(() => {
        headerReader().onStatusChange(AIRunStatus.Completed);
        headerReader().onReportSummaryChange(
          "Pool exhaustion in checkout-api.",
        );
      });

      let header: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );

      expect(header.aiInvestigationStatus).toBe(AIRunStatus.Completed);
      expect(header.aiInvestigationSummary).toBe(
        "Pool exhaustion in checkout-api.",
      );

      act(() => {
        headerReader().onReportSummaryChange(null);
      });

      header = latestProps<ChangeStateProps>(pageCase.changeStateKey);

      expect(header.aiInvestigationSummary).toBeNull();
      expect(header.aiInvestigationVerdict).toBeNull();

      act(() => {
        headerReader().onVerdictChange(AIRunHumanVerdict.Rejected);
      });

      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey)
          .aiInvestigationVerdict,
      ).toBe(AIRunHumanVerdict.Rejected);
      // Status, summary and verdict changes never remount the reader.
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      // Nor draw the AI card, which waits for its tab.
      expect(mountCounts["InvestigationPanel"]).toBeUndefined();
    });

    test("once Telemetry & AI is opened, the AI card keeps the header's status, summary and verdict, handed the same callbacks", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      act(() => {
        headerReader().onStatusChange(AIRunStatus.Completed);
        headerReader().onReportSummaryChange("Pool exhaustion.");
        headerReader().onVerdictChange(AIRunHumanVerdict.Confirmed);
      });

      await openTelemetryAndAiTab();

      const card: InvestigationPanelProps = aiCard();
      const reader: InvestigationPanelProps = headerReader();

      expect(card.subjectType).toBe(pageCase.noun);
      expect(card.subjectId.toString()).toBe(EVENT_ID);
      expect(card.onStatusChange).toBe(reader.onStatusChange);
      expect(card.onReportSummaryChange).toBe(reader.onReportSummaryChange);
      expect(card.onVerdictChange).toBe(reader.onVerdictChange);
      expect(card.onAnalysisAvailable).toBe(reader.onAnalysisAvailable);

      // Drawing the card left the header as the reader had it.
      let header: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );
      expect(header.aiInvestigationStatus).toBe(AIRunStatus.Completed);
      expect(header.aiInvestigationSummary).toBe("Pool exhaustion.");
      expect(header.aiInvestigationVerdict).toBe(AIRunHumanVerdict.Confirmed);

      act(() => {
        aiCard().onStatusChange(AIRunStatus.Running);
        aiCard().onReportSummaryChange(null);
        aiCard().onVerdictChange(null);
      });

      header = latestProps<ChangeStateProps>(pageCase.changeStateKey);
      expect(header.aiInvestigationStatus).toBe(AIRunStatus.Running);
      expect(header.aiInvestigationSummary).toBeNull();
      expect(header.aiInvestigationVerdict).toBeNull();

      // Back on the overview, the card stays drawn, and the reader mounted.
      fireEvent.click(screen.getByRole("tab", { name: "Overview & Timeline" }));
      await flush();

      expect(mountCounts["InvestigationPanel"]).toBe(1);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
    });

    test("the feed reads again once per run whose report is out, whether the reader or the AI card saw it first", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();
      await flush();

      const RUN_ID: string = "33333333-3333-4333-8333-333333333333";
      const NEXT_RUN_ID: string = "44444444-4444-4444-8444-444444444444";
      const feedToken: () => number = (): number => {
        return latestProps<{ refreshToken: number }>("Feed").refreshToken;
      };
      const feedTokenBefore: number = feedToken();

      act(() => {
        headerReader().onAnalysisAvailable(RUN_ID);
      });
      await flush();

      expect(feedToken()).toBe(feedTokenBefore + 1);

      await openTelemetryAndAiTab();

      // The card sees the same run's report: the feed already has it.
      act(() => {
        aiCard().onAnalysisAvailable(RUN_ID);
        headerReader().onAnalysisAvailable(RUN_ID);
      });
      await flush();

      expect(feedToken()).toBe(feedTokenBefore + 1);

      // A new run's report is a new entry.
      act(() => {
        aiCard().onAnalysisAvailable(NEXT_RUN_ID);
      });
      await flush();

      expect(feedToken()).toBe(feedTokenBefore + 2);
    });

    /*
     * The AI card is drawn when its tab is first opened, so the header's
     * "View report" opens the tab and goes to a card drawn in the same pass:
     * its anchor is there, and it is listening for its report to be opened.
     */
    test("the header's View report opens Telemetry & AI and goes to the AI card drawn there, its report opened", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      const scrolledTo: Array<Element> = [];
      Object.defineProperty(Element.prototype, "scrollIntoView", {
        configurable: true,
        writable: true,
        value: function (this: Element): void {
          scrolledTo.push(this);
        },
      });
      let reportOpenings: number = 0;
      const countReportOpening: () => void = (): void => {
        reportOpenings++;
      };
      window.addEventListener(
        AI_INVESTIGATION_OPEN_REPORT_EVENT,
        countReportOpening,
      );

      try {
        pageCase.renderPage();
        await waitForPage();
        /*
         * The tabs tell the page which tab they opened on in an effect,
         * which React may have scheduled outside the test's act: let it
         * run, as it has long before a reader can click anything.
         */
        await act(async () => {
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 20);
          });
        });

        expect(mountCounts["InvestigationPanel"]).toBeUndefined();

        act(() => {
          latestProps<{ onViewAIInvestigation: () => void }>(
            pageCase.changeStateKey,
          ).onViewAIInvestigation();
        });
        await waitFor(() => {
          expect(scrolledTo).toHaveLength(1);
        });

        expect(
          screen.getByRole("tab", { name: "Telemetry & AI" }),
        ).toHaveAttribute("aria-selected", "true");
        expect(mountCounts["InvestigationPanel"]).toBe(1);
        expect(scrolledTo).toEqual([
          document.getElementById(AI_INVESTIGATION_PANEL_ID),
        ]);
        expect(scrolledTo[0]).toContainElement(
          screen.getByTestId("stub-InvestigationPanel"),
        );
        expect(reportOpenings).toBe(1);
      } finally {
        window.removeEventListener(
          AI_INVESTIGATION_OPEN_REPORT_EVENT,
          countReportOpening,
        );
        delete (Element.prototype as unknown as { scrollIntoView?: unknown })
          .scrollIntoView;
      }
    });
  });

  /*
   * The times stand under the states they belong to, in the header: the page
   * draws no card of them, and hands the header all they are worked out from.
   */
  describe("the times under the states", () => {
    test("hands the header every move of a reopened event, and who made each", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const header: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );

      expect(header.states).toHaveLength(3);
      expect(
        header.stateTimeline?.map(
          (
            entry: IncidentStateTimeline | AlertStateTimeline,
          ): Date | undefined => {
            return entry.startsAt;
          },
        ),
      ).toEqual([0, 5, 20, 60, 70].map(minutesAfterStart));

      // Who made a move is read with it.
      const timelineRead: { select: Record<string, unknown> } | undefined =
        getListMock.mock.calls
          .map((call: Array<unknown>) => {
            return call[0] as {
              modelType: unknown;
              select: Record<string, unknown>;
            };
          })
          .find((request: { modelType: unknown }): boolean => {
            return request.modelType === pageCase.timelineModel;
          });

      expect(timelineRead?.select).toEqual(
        expect.objectContaining({
          startsAt: true,
          createdByActorType: true,
          createdByUserId: true,
          createdByUser: { name: true, email: true, profilePictureId: true },
        }),
      );
    });

    test("hands the header when somebody was first paged, for how long after it was answered", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      getItemMock.mockImplementation(() => {
        const event: Incident | Alert = pageCase.buildEvent();
        event.firstPagedAt = minutesAfterStart(1);
        return Promise.resolve(event);
      });

      pageCase.renderPage();
      await waitForPage();

      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey).firstPagedAt,
      ).toEqual(minutesAfterStart(1));
      expect(
        (getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> })
          .select["firstPagedAt"],
      ).toBe(true);
    });

    test("hands the header no page when nobody was paged", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey).firstPagedAt,
      ).toBeUndefined();
    });

    test("nothing stands between the header and the tabs", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const header: HTMLElement = screen.getByTestId(
        `stub-${pageCase.changeStateKey}`,
      );
      const tabs: HTMLElement = screen.getByRole("tablist");
      const between: Array<Element> = Array.from(
        document.querySelectorAll("*"),
      ).filter((element: Element): boolean => {
        return (
          Boolean(
            header.compareDocumentPosition(element) &
              Node.DOCUMENT_POSITION_FOLLOWING,
          ) &&
          Boolean(
            tabs.compareDocumentPosition(element) &
              Node.DOCUMENT_POSITION_PRECEDING,
          ) &&
          !element.contains(tabs) &&
          Boolean(element.textContent)
        );
      });

      expect(between).toEqual([]);
    });
  });

  describe("layout", () => {
    const expectInDocumentOrder: (testIds: Array<string>) => void = (
      testIds: Array<string>,
    ): void => {
      const elements: Array<HTMLElement> = testIds.map((testId: string) => {
        return screen.getByTestId(testId);
      });

      for (let index: number = 1; index < elements.length; index++) {
        expect(
          elements[index - 1]!.compareDocumentPosition(elements[index]!) &
            Node.DOCUMENT_POSITION_FOLLOWING,
        ).toBeTruthy();
      }
    };

    test("the left column leads with what happened, then the AI investigation", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expectInDocumentOrder(pageCase.leftColumnOrder);
    });

    /*
     * Block 43: what OneUptime AI does to fix it is the AI card's second
     * step, up top - it was a card of its own far down the page, under the
     * telemetry, and easy to miss. The page tells the card when the record
     * is resolved, so it does not offer to try fixing it again.
     */
    test("draws no Remediation card of its own, and tells the AI card whether the record is resolved", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expect(screen.queryByTestId("stub-Remediation")).toBeNull();
      expect(screen.queryByText("What auto-remediation did")).toBeNull();
      // The header's own read is told too: it reads no more on a resolved one.
      expect(headerReader().isRecordResolved).toBe(false);

      await openTelemetryAndAiTab();

      expect(aiCard().isRecordResolved).toBe(false);

      serve(pageCase, {
        timeline: [...REOPENED_TIMELINE, [RESOLVED_STATE_ID, 100]],
      });

      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      await waitFor(() => {
        expect(aiCard().isRecordResolved).toBe(true);
      });
      expect(headerReader().isRecordResolved).toBe(true);
      // The same card, told the record is resolved: never unmounted.
      expect(mountCounts["InvestigationPanel"]).toBe(1);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
    });

    test("What happened shows the event's own description and root cause, and a save refreshes in place", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      getItemMock.mockImplementation(() => {
        const event: Incident | Alert = pageCase.buildEvent();
        event.description = "Checkout spun for 30 seconds.";
        event.rootCause = "DB_POOL_MAX was cut to 10.";
        return Promise.resolve(event);
      });

      pageCase.renderPage();
      await waitForPage();

      type WhatHappenedProps = {
        modelType: unknown;
        modelId: ObjectID;
        description?: string;
        rootCause?: string;
        onSaved: () => void;
      };

      let card: WhatHappenedProps =
        latestProps<WhatHappenedProps>("WhatHappened");

      expect(card.modelType).toBe(pageCase.eventModel);
      expect(card.modelId.toString()).toBe(EVENT_ID);
      expect(card.description).toBe("Checkout spun for 30 seconds.");
      expect(card.rootCause).toBe("DB_POOL_MAX was cut to 10.");

      const readsBefore: number = countItemReads();
      const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
        "Feed",
      ).refreshToken;

      getItemMock.mockImplementation(() => {
        const event: Incident | Alert = pageCase.buildEvent();
        event.description = "Checkout spun for 30 seconds.";
        event.rootCause = "Rolled back to 2026.09.14-1.";
        return Promise.resolve(event);
      });

      act(() => {
        card.onSaved();
      });

      await waitFor(() => {
        card = latestProps<WhatHappenedProps>("WhatHappened");
        expect(card.rootCause).toBe("Rolled back to 2026.09.14-1.");
      });

      expect(countItemReads()).toBe(readsBefore + 1);
      // An edited root cause is a new feed entry, and nothing remounts.
      expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
        feedTokenBefore + 1,
      );
      expect(mountCounts["WhatHappened"]).toBe(1);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
    });

    test("an event nobody wrote anything about hands the card nothing to show", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const card: { description?: string; rootCause?: string } = latestProps<{
        description?: string;
        rootCause?: string;
      }>("WhatHappened");

      expect(card.description).toBeUndefined();
      expect(card.rootCause).toBeUndefined();
    });

    test("the right column orders details, then the rest, custom fields last", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expectInDocumentOrder(pageCase.rightColumnOrder);
    });

    test("the details card is compact, fetches nothing extra, and lists when and who first", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const details: CardModelDetailProps = latestProps<CardModelDetailProps>(
        `CardModelDetail:${pageCase.detailsCardName}`,
      );

      expect(details.modelDetailProps.style).toBe(DetailStyle.Compact);
      expect(details.modelDetailProps.onBeforeFetch).toBeUndefined();
      expect(
        details.modelDetailProps.fields.map((field: DetailFieldProps) => {
          return field.title;
        }),
      ).toEqual(pageCase.expectedDetailTitles);

      const resources: CardModelDetailProps = latestProps<CardModelDetailProps>(
        "CardModelDetail:Affected Resources",
      );

      expect(resources.modelDetailProps.style).toBe(DetailStyle.Compact);
    });

    /*
     * The right column is about 300px wide. Side-by-side headers squeezed
     * each card's title into a one-word-per-line column beside a long
     * "Edit Incident" button, and two resource tiles per row clipped every
     * name, so every card there stacks its header and the resources render
     * in one column.
     */
    test("every right-column card stacks its header, edit buttons say Edit, resources use one column", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      interface SidebarCardProps {
        editButtonText?: string;
        isEditable?: boolean;
        cardProps: {
          title?: string;
          description?: string;
          headerLayout?: string;
          buttons?: Array<unknown>;
        };
        modelDetailProps: {
          fields: Array<DetailFieldProps>;
        };
      }

      const details: SidebarCardProps = latestProps<SidebarCardProps>(
        `CardModelDetail:${pageCase.detailsCardName}`,
      );
      const resources: SidebarCardProps = latestProps<SidebarCardProps>(
        "CardModelDetail:Affected Resources",
      );

      for (const card of [details, resources]) {
        expect(card.cardProps.headerLayout).toBe("stacked");
        expect(card.editButtonText).toBe("Edit");
        // Still editable: the short label changes the words, not the gating.
        expect(card.isEditable).toBe(true);
        expect(card.cardProps.description).toBeTruthy();
        expect((card.cardProps.description || "").length).toBeLessThan(70);
      }

      expect(details.cardProps.title).toBe(pageCase.detailsCardName);
      expect(details.cardProps.description).toBe(
        `Key facts about this ${pageCase.noun}.`,
      );
      expect(resources.cardProps.title).toBe("Affected Resources");

      const displayField: DetailFieldProps | undefined =
        resources.modelDetailProps.fields.find((field: DetailFieldProps) => {
          return Boolean(field.getElement);
        });

      expect(displayField).toBeDefined();

      const display: ReactElement = displayField!.getElement!(
        new pageCase.eventModel(),
      );

      expect((display.props as { columns?: number }).columns).toBe(1);

      expect(
        latestProps<{ headerLayout?: string }>("CustomFields").headerLayout,
      ).toBe("stacked");

      if (pageCase.noun === "incident") {
        expect(
          latestProps<{ headerLayout?: string }>("Roles").headerLayout,
        ).toBe("stacked");
      }
    });

    test("hands the series labels it already read to the resource card", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expect(
        latestProps<{ seriesLabels: unknown }>("SeriesResource").seriesLabels,
      ).toEqual({ "host.name": "prod-01" });
    });

    /*
     * The Affected Resources editor holds a picker whose placeholder names a
     * dozen resource types. In the default 512px modal it was cut off and
     * every chip cramped, so the card edits in a Medium one.
     */
    test("the Affected Resources card edits in a Medium modal", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expect(
        latestProps<{ createEditModalWidth?: ModalWidth }>(
          "CardModelDetail:Affected Resources",
        ).createEditModalWidth,
      ).toBe(ModalWidth.Medium);
    });
  });

  describe("measurements card", () => {
    interface MeasurementsProps {
      source: EventMeasurementSource;
      eventId: ObjectID;
      isEventOver: boolean;
      refreshKey: string;
      headerLayout: string;
    }

    test("reads this event's own measurements, in a stacked card", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const props: MeasurementsProps =
        latestProps<MeasurementsProps>("Measurements");

      expect(props.source).toBe(pageCase.measurementsSource);
      expect(props.eventId.toString()).toBe(EVENT_ID);
      expect(props.headerLayout).toBe("stacked");
      expect(mountCounts["Measurements"]).toBe(1);
    });

    test("an open event's measurements still wait on its states", async () => {
      // Reopened and acknowledged again: open.
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      expect(latestProps<MeasurementsProps>("Measurements").isEventOver).toBe(
        false,
      );
    });

    test("a resolved event's do not: the card is told it is over", async () => {
      serve(pageCase, {
        timeline: [
          [CREATED_STATE_ID, 0],
          [RESOLVED_STATE_ID, 20],
        ],
      });

      pageCase.renderPage();
      await waitForPage();

      expect(latestProps<MeasurementsProps>("Measurements").isEventOver).toBe(
        true,
      );
    });

    test("an action makes it read again, in place, and says when the event is over", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const before: MeasurementsProps =
        latestProps<MeasurementsProps>("Measurements");

      serve(pageCase, {
        timeline: [...REOPENED_TIMELINE, [RESOLVED_STATE_ID, 100]],
      });

      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      await waitFor(() => {
        expect(latestProps<MeasurementsProps>("Measurements").isEventOver).toBe(
          true,
        );
      });

      const after: MeasurementsProps =
        latestProps<MeasurementsProps>("Measurements");

      // The state timeline changed, so the key did: the card reads again.
      expect(after.refreshKey).not.toBe(before.refreshKey);
      // The same card, told to read again: never unmounted.
      expect(mountCounts["Measurements"]).toBe(1);
    });

    /*
     * Only a state change moves a measurement. An AI report arriving, a
     * note, a role or a details edit refresh the feed or the page, and the
     * card must not read its rows again for any of them.
     */
    test("nothing but a state change makes it read again", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const key: string =
        latestProps<MeasurementsProps>("Measurements").refreshKey;

      act(() => {
        headerReader().onAnalysisAvailable(
          "33333333-3333-4333-8333-333333333333",
        );
      });
      await flush();

      expect(latestProps<MeasurementsProps>("Measurements").refreshKey).toBe(
        key,
      );

      // A details edit re-reads the page, the same timeline included.
      act(() => {
        latestProps<CardModelDetailProps>(
          `CardModelDetail:${pageCase.detailsCardName}`,
        ).onSaveSuccess!();
      });
      await waitFor(() => {
        expect(countItemReads()).toBeGreaterThan(1);
      });
      await flush();

      expect(latestProps<MeasurementsProps>("Measurements").refreshKey).toBe(
        key,
      );
    });
  });

  /*
   * #12443: the page reads the project's states once - on a first load,
   * through the cache - and the timeline once, and hands both to its header,
   * which reads neither again. A state action reads the timeline again, not
   * the states, and the header waits for that read.
   */
  describe("what it reads, and hands its header", () => {
    const listReadsOf: (model: unknown) => number = (
      model: unknown,
    ): number => {
      return getListMock.mock.calls.filter((call: Array<unknown>): boolean => {
        return (call[0] as { modelType: unknown }).modelType === model;
      }).length;
    };

    test("opening it reads the states once and the timeline once, and hands both to the header", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();
      await flush();

      expect(listReadsOf(pageCase.stateModel)).toBe(1);
      expect(listReadsOf(pageCase.timelineModel)).toBe(1);

      const header: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );
      expect(
        (header.states || []).map(
          (state: IncidentState | AlertState): string | undefined => {
            return state.id?.toString();
          },
        ),
      ).toEqual([CREATED_STATE_ID, ACKNOWLEDGED_STATE_ID, RESOLVED_STATE_ID]);
      expect(header.stateTimeline).toHaveLength(REOPENED_TIMELINE.length);
    });

    /*
     * #13775: a state may be only for some labels, so the header has to know
     * the record's - the ones it has now: a label added in the details card
     * offers its states without a reload.
     */
    test("hands the header the record's labels, and the new ones once the details card saved them", async () => {
      let labelIds: Array<string> = ["44444444-4444-4444-8444-444444444441"];

      serve(pageCase, { timeline: REOPENED_TIMELINE });
      getItemMock.mockImplementation(() => {
        const event: Incident | Alert = pageCase.buildEvent();
        event.labels = labelIds.map((id: string): Label => {
          const label: Label = new Label();
          label.id = new ObjectID(id);
          return label;
        });
        return Promise.resolve(event);
      });

      const labelsOfHeader: () => Array<string | undefined> | undefined = ():
        | Array<string | undefined>
        | undefined => {
        return latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).labels?.map((label: Label): string | undefined => {
          return label.id?.toString();
        });
      };

      pageCase.renderPage();
      await waitForPage();
      await flush();

      expect(
        (getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> })
          .select["labels"],
      ).toEqual({ _id: true });
      expect(labelsOfHeader()).toEqual(labelIds);

      labelIds = [...labelIds, "44444444-4444-4444-8444-444444444442"];

      act(() => {
        latestProps<CardModelDetailProps>(
          `CardModelDetail:${pageCase.detailsCardName}`,
        ).onSaveSuccess!();
      });

      await waitFor(() => {
        expect(labelsOfHeader()).toEqual(labelIds);
      });

      // And none, once the last one is taken off: never "not read".
      labelIds = [];

      act(() => {
        latestProps<CardModelDetailProps>(
          `CardModelDetail:${pageCase.detailsCardName}`,
        ).onSaveSuccess!();
      });

      await waitFor(() => {
        expect(labelsOfHeader()).toEqual([]);
      });
    });

    test("a state action reads the timeline again, not the states, and the header waits for that read", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();
      await flush();

      // The timeline's read again answers when the test says.
      const timelineAgain: Deferred<unknown> = createDeferred<unknown>();
      const answer: (...args: Array<unknown>) => unknown =
        getListMock.getMockImplementation() as (
          ...args: Array<unknown>
        ) => unknown;
      getListMock.mockImplementation((...args: Array<unknown>) => {
        if (
          (args[0] as { modelType: unknown }).modelType ===
          pageCase.timelineModel
        ) {
          return timelineAgain.promise;
        }
        return answer(...args);
      });

      let isDone: boolean = false;
      let done: Promise<void> = Promise.resolve();

      act(() => {
        done = Promise.resolve(
          latestProps<ChangeStateProps>(
            pageCase.changeStateKey,
          ).onActionComplete(),
        ).then((): void => {
          isDone = true;
        });
      });
      await flush();

      // Read again, and waited for: the states are not read again.
      expect(isDone).toBe(false);
      expect(listReadsOf(pageCase.timelineModel)).toBe(2);
      expect(listReadsOf(pageCase.stateModel)).toBe(1);

      await act(async () => {
        timelineAgain.resolve(
          listResult(
            pageCase.buildTimeline([
              ...REOPENED_TIMELINE,
              [RESOLVED_STATE_ID, 100],
            ]),
          ),
        );
        await done;
      });

      expect(isDone).toBe(true);
      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey).stateTimeline,
      ).toHaveLength(REOPENED_TIMELINE.length + 1);
      expect(listReadsOf(pageCase.stateModel)).toBe(1);
    });

    test("another one opened within the minute reads no states again", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();
      await flush();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());

      await waitFor(() => {
        expect(listReadsOf(pageCase.timelineModel)).toBe(2);
      });
      await flush();

      expect(listReadsOf(pageCase.stateModel)).toBe(1);
      expect(
        latestProps<ChangeStateProps>(pageCase.changeStateKey).states,
      ).toHaveLength(3);
    });
  });

  describe("background refresh", () => {
    test("an action refreshes the page without unmounting a single card", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      ownersAnswer = [];

      pageCase.renderPage();
      await waitForPage();

      const skeletonSeen: Array<boolean> = [];
      const observer: MutationObserver = new MutationObserver(() => {
        if (document.body.textContent?.includes(`Loading ${pageCase.noun}`)) {
          skeletonSeen.push(true);
        }
      });

      observer.observe(document.body, {
        childList: true,
        subtree: true,
        characterData: true,
      });

      const readsBefore: number = countItemReads();
      const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
        "Feed",
      ).refreshToken;

      serve(pageCase, {
        timeline: [...REOPENED_TIMELINE, [RESOLVED_STATE_ID, 100]],
      });

      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      await waitFor(() => {
        expect(
          latestProps<ChangeStateProps>(pageCase.changeStateKey).stateTimeline,
        ).toHaveLength(REOPENED_TIMELINE.length + 1);
      });

      observer.disconnect();

      expect(countItemReads()).toBe(readsBefore + 1);
      expect(skeletonSeen).toEqual([]);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      expect(mountCounts["Feed"]).toBe(1);
      expect(mountCounts[pageCase.changeStateKey]).toBe(1);
      // The state change is a new feed entry.
      expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
        feedTokenBefore + 1,
      );
      // Resolved now: Add owners is no longer offered beside "None".
      expect(
        factValueProps(factNamed(pageCase, "Owners")).addOwners,
      ).toBeUndefined();
    });

    test("saving the details card refreshes the header data and the feed", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
        "Feed",
      ).refreshToken;

      serve(pageCase, {
        timeline: REOPENED_TIMELINE,
        severityName: "Major",
      });

      act(() => {
        latestProps<CardModelDetailProps>(
          `CardModelDetail:${pageCase.detailsCardName}`,
        ).onSaveSuccess!();
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });

      expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
        feedTokenBefore + 1,
      );
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
    });

    test("a failed refresh keeps the page and says so, with a working retry", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      getItemMock.mockImplementationOnce(() => {
        return Promise.reject(new Error("Gateway timeout"));
      });

      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      const banner: HTMLElement = await screen.findByRole("alert");

      expect(banner).toHaveTextContent(
        `Could not refresh this ${pageCase.noun}. Gateway timeout`,
      );
      expect(
        screen.getByTestId("stub-InvestigationHeaderReader"),
      ).toBeInTheDocument();
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);

      fireEvent.click(
        within(banner).getByRole("button", { name: "Try again" }),
      );

      await waitFor(() => {
        expect(screen.queryByRole("alert")).toBeNull();
      });
    });

    test("the refresh banner can be dismissed", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      getItemMock.mockImplementationOnce(() => {
        return Promise.reject(new Error("Gateway timeout"));
      });

      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      const banner: HTMLElement = await screen.findByRole("alert");

      fireEvent.click(within(banner).getByRole("button", { name: "Dismiss" }));

      expect(screen.queryByRole("alert")).toBeNull();
    });

    test("an older refresh that answers last cannot overwrite a newer one", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();
      await waitForPage();

      const older: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      const newer: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();

      getItemMock
        .mockImplementationOnce(() => {
          return older.promise;
        })
        .mockImplementationOnce(() => {
          return newer.promise;
        });

      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });
      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      await act(async () => {
        newer.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });

      await act(async () => {
        older.resolve(pageCase.buildEvent("Minor"));
      });

      expect(severityInHeader(pageCase)).toBe("Major");
    });
  });

  /*
   * The overview is an index route inside the event's layout, and the AI
   * report links one event to another on the same route, so following such a
   * link re-renders this page with a new id instead of remounting it. The
   * first render for the new id used to hand every card the new id over the
   * previous event's header and numbers (each card firing its requests) before
   * an effect flipped the page back to its skeleton and the cards fetched
   * again once the new event landed.
   */
  describe("moving to another event on the same route", () => {
    type ServeOtherFunction = (
      otherItem: Promise<Incident | Alert>,
      fallbackSeverityName?: string,
    ) => void;

    // The next event's row answers when the test says; the first one's at once.
    const serveOther: ServeOtherFunction = (
      otherItem: Promise<Incident | Alert>,
      fallbackSeverityName?: string,
    ): void => {
      getItemMock.mockImplementation((...args: Array<unknown>) => {
        if (itemRequestId(args) === OTHER_EVENT_ID) {
          return otherItem;
        }

        return Promise.resolve(pageCase.buildEvent(fallbackSeverityName));
      });
    };

    test("shows the skeleton at once and mounts no card for the new id before its data lands", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();
      await flush();

      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);

      const otherItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      serveOther(otherItem.promise);

      const readsBefore: number = countItemReads();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());

      // Straight after the re-render: the skeleton, and not one card.
      expect(screen.getByRole("status")).toHaveTextContent(
        `Loading ${pageCase.noun}`,
      );
      expect(screen.queryByTestId("stub-InvestigationHeaderReader")).toBeNull();
      expect(
        screen.queryByTestId(`stub-${pageCase.changeStateKey}`),
      ).toBeNull();

      await waitFor(() => {
        expect(countItemReads()).toBe(readsBefore + 1);
      });
      await flush();

      expect(itemRequestId(getItemMock.mock.calls[readsBefore]!)).toBe(
        OTHER_EVENT_ID,
      );
      // No card rendered (and so none fetched) for the new id yet.
      expect(stubsRenderedWithId(OTHER_EVENT_ID)).toEqual([]);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);

      await act(async () => {
        otherItem.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });
      // Let the mount effects of that render run before counting mounts.
      await flush();

      // Exactly one mount per event: the first one's and the next one's.
      expect(mountCounts["InvestigationHeaderReader"]).toBe(2);
      expect(mountCounts["Feed"]).toBe(2);
      expect(mountCounts[pageCase.changeStateKey]).toBe(2);
      expect(
        (
          latestProps<{ subjectId: ObjectID }>("InvestigationHeaderReader")
            .subjectId as ObjectID
        ).toString(),
      ).toBe(OTHER_EVENT_ID);

      // The header never showed the previous event's severity under the new id.
      const headerSeveritiesForOther: Array<string | undefined> = propsHistory<
        ChangeStateProps & Record<string, unknown>
      >(pageCase.changeStateKey)
        .filter((props: ChangeStateProps & Record<string, unknown>) => {
          const id: unknown = props["incidentId"] || props["alertId"];
          return id instanceof ObjectID && id.toString() === OTHER_EVENT_ID;
        })
        .map((props: ChangeStateProps) => {
          return props.severity?.name;
        });

      expect(headerSeveritiesForOther.length).toBeGreaterThan(0);
      expect(new Set(headerSeveritiesForOther)).toEqual(new Set(["Major"]));
    });

    test("a background refresh of the previous event that answers late is ignored", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();

      const lateRefresh: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      const otherItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();

      getItemMock.mockImplementation((...args: Array<unknown>) => {
        return itemRequestId(args) === OTHER_EVENT_ID
          ? otherItem.promise
          : lateRefresh.promise;
      });

      // A refresh of the first event is in flight when the reader moves on.
      act(() => {
        latestProps<ChangeStateProps>(
          pageCase.changeStateKey,
        ).onActionComplete();
      });

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());
      await flush();

      await act(async () => {
        lateRefresh.resolve(pageCase.buildEvent("Minor"));
      });
      await flush();

      expect(screen.getByRole("status")).toHaveTextContent(
        `Loading ${pageCase.noun}`,
      );
      expect(stubsRenderedWithId(OTHER_EVENT_ID)).toEqual([]);

      await act(async () => {
        otherItem.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });
      // Let the mount effects of that render run before counting mounts.
      await flush();

      expect(severitiesInHeader(pageCase)).not.toContain("Minor");
      expect(mountCounts["InvestigationHeaderReader"]).toBe(2);
    });

    test("a responder's verdict stays with the event it was given on", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();

      const verdictInHeader: () => AIRunHumanVerdict | null | undefined = ():
        | AIRunHumanVerdict
        | null
        | undefined => {
        return latestProps<ChangeStateProps>(pageCase.changeStateKey)
          .aiInvestigationVerdict;
      };
      const reportVerdict: (verdict: AIRunHumanVerdict | null) => void = (
        verdict: AIRunHumanVerdict | null,
      ): void => {
        act(() => {
          latestProps<InvestigationPanelProps>(
            "InvestigationHeaderReader",
          ).onVerdictChange(verdict);
        });
      };

      expect(verdictInHeader()).toBeNull();

      reportVerdict(AIRunHumanVerdict.Rejected);
      expect(verdictInHeader()).toBe(AIRunHumanVerdict.Rejected);

      reportVerdict(AIRunHumanVerdict.Confirmed);
      expect(verdictInHeader()).toBe(AIRunHumanVerdict.Confirmed);

      // A repeated report changes nothing, and nothing remounts the header's reader.
      const headerRenders: number = propsHistory<ChangeStateProps>(
        pageCase.changeStateKey,
      ).length;
      reportVerdict(AIRunHumanVerdict.Confirmed);
      expect(
        propsHistory<ChangeStateProps>(pageCase.changeStateKey).length,
      ).toBe(headerRenders);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);

      const otherItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      serveOther(otherItem.promise);

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());
      await flush();

      await act(async () => {
        otherItem.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });

      // The next event's header never carried the previous confirmation.
      const verdictsForOther: Array<AIRunHumanVerdict | null | undefined> =
        propsHistory<ChangeStateProps & Record<string, unknown>>(
          pageCase.changeStateKey,
        )
          .filter((props: ChangeStateProps & Record<string, unknown>) => {
            const id: unknown = props["incidentId"] || props["alertId"];
            return id instanceof ObjectID && id.toString() === OTHER_EVENT_ID;
          })
          .map((props: ChangeStateProps) => {
            return props.aiInvestigationVerdict;
          });

      expect(verdictsForOther.length).toBeGreaterThan(0);
      expect(new Set(verdictsForOther)).toEqual(new Set([null]));

      // Its own reader reports its own verdict.
      reportVerdict(AIRunHumanVerdict.Rejected);
      expect(verdictInHeader()).toBe(AIRunHumanVerdict.Rejected);
    });

    test("a first load of the previous event that answers after the switch is ignored", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const firstItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      const otherItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();

      getItemMock.mockImplementation((...args: Array<unknown>) => {
        return itemRequestId(args) === OTHER_EVENT_ID
          ? otherItem.promise
          : firstItem.promise;
      });

      const view: RenderResult = pageCase.renderPage();
      await flush();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());
      await flush();

      await act(async () => {
        firstItem.resolve(pageCase.buildEvent("Minor"));
      });
      await flush();

      // Still loading the event the reader is on; nothing mounted at all.
      expect(screen.getByRole("status")).toHaveTextContent(
        `Loading ${pageCase.noun}`,
      );
      expect(mountCounts["InvestigationHeaderReader"]).toBeUndefined();

      await act(async () => {
        otherItem.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });
      // Let the mount effects of that render run before counting mounts.
      await flush();

      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      expect(severitiesInHeader(pageCase)).not.toContain("Minor");
    });

    test("a failed first load of the next event shows its error, not the previous event", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();

      getItemMock.mockImplementation((...args: Array<unknown>) => {
        return itemRequestId(args) === OTHER_EVENT_ID
          ? Promise.reject(new Error("The database is asleep"))
          : Promise.resolve(pageCase.buildEvent());
      });

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());

      expect(
        await screen.findByText("The database is asleep"),
      ).toBeInTheDocument();
      expect(screen.queryByTestId("stub-InvestigationHeaderReader")).toBeNull();
      expect(stubsRenderedWithId(OTHER_EVENT_ID)).toEqual([]);

      serve(pageCase, {
        timeline: REOPENED_TIMELINE,
        severityName: "Major",
      });
      fireEvent.click(screen.getByTestId("refresh-button"));

      await waitForPage();

      expect(screen.queryByText("The database is asleep")).toBeNull();
      expect(severityInHeader(pageCase)).toBe("Major");
    });

    test("a refresh fired late by a card of the previous event cannot cancel the next event's load", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();

      // Handed to the previous event's header; it can still call it later.
      const previousOnActionComplete: () => void =
        latestProps<ChangeStateProps>(pageCase.changeStateKey).onActionComplete;

      const otherItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      serveOther(otherItem.promise, "Minor");

      const readsBefore: number = countItemReads();

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());

      await waitFor(() => {
        expect(countItemReads()).toBe(readsBefore + 1);
      });

      // e.g. a state change on the previous event whose save lands now.
      act(() => {
        previousOnActionComplete();
      });
      await flush();

      // It read nothing: the previous event is not on screen any more.
      expect(countItemReads()).toBe(readsBefore + 1);

      await act(async () => {
        otherItem.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });
      // Let the mount effects of that render run before counting mounts.
      await flush();

      expect(severitiesInHeader(pageCase)).not.toContain("Minor");
    });

    test("the AI status and summary of the previous event never reach the next one's header", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      const view: RenderResult = pageCase.renderPage();
      await waitForPage();

      const previousReader: InvestigationPanelProps =
        latestProps<InvestigationPanelProps>("InvestigationHeaderReader");

      act(() => {
        previousReader.onStatusChange(AIRunStatus.Completed);
        previousReader.onReportSummaryChange(
          "Pool exhaustion in checkout-api.",
        );
      });

      const otherItem: Deferred<Incident | Alert> = createDeferred<
        Incident | Alert
      >();
      serveOther(otherItem.promise);

      currentEventId = OTHER_EVENT_ID;
      view.rerender(pageCase.pageElement());
      await flush();

      await act(async () => {
        otherItem.resolve(pageCase.buildEvent("Major"));
      });

      await waitFor(() => {
        expect(severityInHeader(pageCase)).toBe("Major");
      });
      // Let the mount effects of that render run before counting mounts.
      await flush();

      const header: ChangeStateProps = latestProps<ChangeStateProps>(
        pageCase.changeStateKey,
      );

      expect(header.aiInvestigationStatus).toBeNull();
      expect(header.aiInvestigationSummary).toBeNull();
    });
  });
});

/*
 * The Affected Resources card. CardModelDetail is stubbed, so the card's
 * display field is read from its latest props and rendered here the way the
 * real card renders it. AffectedResourcesDisplay is stubbed for the page too,
 * so the element its getElement returns is re-rendered with the real
 * display: what is asserted is what a reader of the card would see.
 */
interface ResourcesFormFieldProps {
  field?: Record<string, unknown>;
  title?: string;
  description?: string;
  fieldType?: FormFieldSchemaType;
  required?: boolean;
  placeholder?: string;
  disabled?: boolean;
  dropdownModal?: { type: unknown; labelField: string; valueField: string };
  showIf?: (values: unknown) => boolean;
  getCustomElement?: (values: unknown, elementProps: unknown) => ReactElement;
}

interface ResourcesCardProps {
  cardProps: { description?: string };
  formFields: Array<ResourcesFormFieldProps>;
  modelDetailProps: { fields: Array<DetailFieldProps> };
}

type ResourcesCardFunction = () => ResourcesCardProps;

const resourcesCard: ResourcesCardFunction = (): ResourcesCardProps => {
  return latestProps<ResourcesCardProps>("CardModelDetail:Affected Resources");
};

type ResourcesDisplayFieldFunction = () => DetailFieldProps;

const resourcesDisplayField: ResourcesDisplayFieldFunction =
  (): DetailFieldProps => {
    const displayField: DetailFieldProps | undefined =
      resourcesCard().modelDetailProps.fields.find(
        (field: DetailFieldProps): boolean => {
          return Boolean(field.getElement);
        },
      );

    if (!displayField) {
      throw new Error("The Affected Resources card has no display field");
    }

    return displayField;
  };

type RenderResourcesDisplayFunction = (item: Incident | Alert) => RenderResult;

const renderResourcesDisplay: RenderResourcesDisplayFunction = (
  item: Incident | Alert,
): RenderResult => {
  const RealAffectedResourcesDisplay: FunctionComponent<
    Record<string, unknown>
  > = (
    jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/AffectedResources/AffectedResourcesDisplay",
    ) as { default: FunctionComponent<Record<string, unknown>> }
  ).default;

  const display: ReactElement = resourcesDisplayField().getElement!(item);

  return render(
    <RealAffectedResourcesDisplay
      {...(display.props as Record<string, unknown>)}
    />,
  );
};

type NamedMonitorFunction = (name: string) => Monitor;

const namedMonitor: NamedMonitorFunction = (name: string): Monitor => {
  const monitor: Monitor = new Monitor();
  monitor.id = new ObjectID(MONITOR_ID);
  monitor.name = name;
  return monitor;
};

type NamedSloFunction = (name: string) => ServiceLevelObjective;

const namedSlo: NamedSloFunction = (name: string): ServiceLevelObjective => {
  const slo: ServiceLevelObjective = new ServiceLevelObjective();
  slo.id = new ObjectID("dddddddd-dddd-4ddd-8ddd-ddddddddddd1");
  slo.name = name;
  return slo;
};

const namedService: (name: string) => Service = (name: string): Service => {
  const service: Service = new Service();
  service.id = new ObjectID("dddddddd-dddd-4ddd-8ddd-ddddddddddd2");
  service.name = name;
  return service;
};

describe("incident-only behaviour", () => {
  /*
   * Measurements can start when the incident was declared, and the server
   * works them out again when that time is corrected.
   */
  test("a corrected declared time makes the Measurements card read again", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const before: string = latestProps<{ refreshKey: string }>(
      "Measurements",
    ).refreshKey;

    getItemMock.mockImplementation(() => {
      const incident: Incident = INCIDENT_CASE.buildEvent() as Incident;
      incident.declaredAt = minutesAfterStart(-5);
      return Promise.resolve(incident);
    });

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Incident Details")
        .onSaveSuccess!();
    });

    await waitFor(() => {
      expect(
        latestProps<{ refreshKey: string }>("Measurements").refreshKey,
      ).not.toBe(before);
    });
  });

  test("hands the header who declared it and when impact began, read with the incident's own row", async () => {
    serve(INCIDENT_CASE, { timeline: REOPENED_TIMELINE });
    getItemMock.mockImplementation(() => {
      const incident: Incident = INCIDENT_CASE.buildEvent() as Incident;
      const probe: Probe = new Probe();
      probe.name = "Probe US";
      incident.createdByProbe = probe;
      incident.isCreatedAutomatically = true;
      // Somebody recorded that customers were hit three minutes earlier.
      incident.impactStartedAt = minutesAfterStart(-3);
      return Promise.resolve(incident);
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const header: ChangeStateProps = latestProps<ChangeStateProps>(
      INCIDENT_CASE.changeStateKey,
    );

    expect(header.openedBy?.probe?.name).toBe("Probe US");
    expect(header.openedBy?.isCreatedAutomatically).toBe(true);
    expect(header.impactStartedAt).toEqual(minutesAfterStart(-3));

    // What the page asked for, to say it: no read of its own beyond the row.
    const select: Record<string, unknown> = (
      getItemMock.mock.calls[0]![0] as { select: Record<string, unknown> }
    ).select;

    expect(select).toEqual(
      expect.objectContaining({
        description: true,
        rootCause: true,
        impactStartedAt: true,
        isCreatedAutomatically: true,
        createdByProbe: { name: true },
        createdByUser: { name: true, email: true, profilePictureId: true },
      }),
    );
  });

  test("a person who declared it is handed on, and so is that nobody did, and no impact start is none", async () => {
    serve(INCIDENT_CASE, { timeline: REOPENED_TIMELINE });
    getItemMock.mockImplementation(() => {
      const incident: Incident = INCIDENT_CASE.buildEvent() as Incident;
      const user: UserModel = new UserModel();
      user.name = new Name("Maya Chen");
      incident.createdByUser = user;
      return Promise.resolve(incident);
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    let header: ChangeStateProps = latestProps<ChangeStateProps>(
      INCIDENT_CASE.changeStateKey,
    );

    expect(header.openedBy?.user?.name?.toString()).toBe("Maya Chen");
    expect(header.impactStartedAt).toBeUndefined();

    getItemMock.mockImplementation(() => {
      const incident: Incident = INCIDENT_CASE.buildEvent() as Incident;
      incident.isCreatedAutomatically = true;
      return Promise.resolve(incident);
    });

    act(() => {
      latestProps<ChangeStateProps>(
        INCIDENT_CASE.changeStateKey,
      ).onActionComplete();
    });

    await waitFor(() => {
      header = latestProps<ChangeStateProps>(INCIDENT_CASE.changeStateKey);
      expect(header.openedBy?.isCreatedAutomatically).toBe(true);
    });
    expect(header.openedBy?.user).toBeUndefined();
  });

  test("names the commander from what the roles card reads, and follows a change made in it", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    // Nothing said about a role nobody has read yet.
    expect(factLabelsOf(INCIDENT_CASE)).toEqual([]);

    const roles: RolesCardProps = latestProps<RolesCardProps>("Roles");

    // Nothing takes the reader to the card: the header gives the role itself.
    expect(roles.id).toBeUndefined();
    expect(roles.assignRequest).toBeUndefined();
    expect(roles.refreshToken).toBe(0);

    act(() => {
      roles.onRolesLoaded(EVENT_ID, rolesReport("Maya Chen"));
    });

    let commander: EventStatusFact | undefined = factsOf(INCIDENT_CASE)[0];

    expect(commander?.label).toBe("Incident Commander");
    expect(commander?.icon).toBe(IconProp.ShieldCheck);
    expect(
      factValueProps(commander).members?.map((member: { name: string }) => {
        return member.name;
      }),
    ).toEqual(["Maya Chen"]);

    // Reassigned in the card: the header follows at once, no read of its own.
    const itemReads: number = countItemReads();

    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        EVENT_ID,
        rolesReport("Sam Rivera"),
      );
    });

    commander = factsOf(INCIDENT_CASE)[0];

    expect(
      factValueProps(commander).members?.map((member: { name: string }) => {
        return member.name;
      }),
    ).toEqual(["Sam Rivera"]);
    expect(countItemReads()).toBe(itemReads);
  });

  test("offers Assign while the incident is open, and only says Not assigned once it is resolved", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        EVENT_ID,
        rolesReport(null),
      );
    });

    let commander: EventStatusFact | undefined = factsOf(INCIDENT_CASE)[0];

    expect(factValueProps(commander).members).toEqual([]);
    expect(typeof factValueProps(commander).onAssign).toBe("function");

    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(ASSIGN_PROJECT_ID));
    const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
      "Feed",
    ).refreshToken;

    // Assign gives the primary role to the person picked, right there.
    await act(async () => {
      await factValueProps(commander).onAssign!({
        kind: PeoplePickerKind.User,
        id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2",
        name: "Jordan Patel",
        description: "jordan.patel@acme-commerce.example",
      });
    });

    expect(createMock).toHaveBeenCalledTimes(1);

    const request: { model: Record<string, unknown>; modelType: unknown } =
      createMock.mock.calls[0]![0] as {
        model: Record<string, unknown>;
        modelType: unknown;
      };

    expect(request.modelType).toBe(IncidentMember);
    expect(String(request.model["incidentId"])).toBe(EVENT_ID);
    expect(String(request.model["projectId"])).toBe(ASSIGN_PROJECT_ID);
    expect(String(request.model["userId"])).toBe(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2",
    );
    expect(String(request.model["incidentRoleId"])).toBe(
      "dddddddd-dddd-4ddd-8ddd-ddddddddddd1",
    );
    // The header names them at once...
    expect(
      factValueProps(factsOf(INCIDENT_CASE)[0]).members?.map(
        (member: { name: string }) => {
          return member.name;
        },
      ),
    ).toEqual(["Jordan Patel"]);
    // ...the roles card reads again, and so does the feed.
    expect(latestProps<RolesCardProps>("Roles").refreshToken).toBe(1);
    expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
      feedTokenBefore + 1,
    );

    // The card's own read confirms who holds it.
    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        EVENT_ID,
        rolesReport("Jordan Patel"),
      );
    });
    expect(
      factValueProps(factsOf(INCIDENT_CASE)[0]).members?.map(
        (member: { name: string }) => {
          return member.name;
        },
      ),
    ).toEqual(["Jordan Patel"]);

    serve(INCIDENT_CASE, {
      timeline: [...REOPENED_TIMELINE, [RESOLVED_STATE_ID, 100]],
    });

    act(() => {
      latestProps<ChangeStateProps>(
        INCIDENT_CASE.changeStateKey,
      ).onActionComplete();
    });

    await waitFor(() => {
      commander = factsOf(INCIDENT_CASE)[0];
      expect(factValueProps(commander).onAssign).toBeUndefined();
    });
    expect(commander?.label).toBe("Incident Commander");
  });

  test("a project without a primary role names no commander", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(EVENT_ID, {
        roles: [
          {
            id: "dddddddd-dddd-4ddd-8ddd-ddddddddddd2",
            name: "Scribe",
            isPrimaryRole: false,
          },
        ],
        members: [],
      });
    });

    expect(factLabelsOf(INCIDENT_CASE)).toEqual([]);
  });

  test("a refused Assign names nobody, and the roles card and the feed are not read again", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });
    createMock.mockRejectedValue(new Error("This user already has this role."));
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(ASSIGN_PROJECT_ID));

    INCIDENT_CASE.renderPage();
    await waitForPage();

    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        EVENT_ID,
        rolesReport(null),
      );
    });

    const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
      "Feed",
    ).refreshToken;

    await act(async () => {
      await expect(
        factValueProps(factsOf(INCIDENT_CASE)[0]).onAssign!({
          kind: PeoplePickerKind.User,
          id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2",
          name: "Jordan Patel",
        }),
      ).rejects.toThrow("This user already has this role.");
    });

    expect(factValueProps(factsOf(INCIDENT_CASE)[0]).members).toEqual([]);
    expect(latestProps<RolesCardProps>("Roles").refreshToken).toBe(0);
    expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
      feedTokenBefore,
    );
  });

  test("a reader who may not give a role is offered no Assign", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });
    currentPermissions = [Permission.IncidentViewer];

    INCIDENT_CASE.renderPage();
    await waitForPage();

    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        EVENT_ID,
        rolesReport(null),
      );
    });

    expect(factValueProps(factsOf(INCIDENT_CASE)[0]).onAssign).toBeUndefined();
  });

  test("the commander comes first, then the owners, then the monitors", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });
    ownersAnswer = [
      ownerTeam("Checkout SRE", "ffffffff-ffff-4fff-8fff-fffffffffff1"),
    ];

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const incident: Incident = new Incident();
    const monitor: Monitor = new Monitor();
    monitor.id = new ObjectID(MONITOR_ID);
    monitor.name = "checkout-api";
    incident.monitors = [monitor];

    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        EVENT_ID,
        rolesReport("Maya Chen"),
      );
      latestProps<CardModelDetailProps>("CardModelDetail:Affected Resources")
        .modelDetailProps.onItemLoaded!(incident);
    });

    expect(factLabelsOf(INCIDENT_CASE)).toEqual([
      "Incident Commander",
      "Owners",
      "Monitor",
    ]);
  });

  test("the Affected Resources card shows the status the incident holds its monitors in, once it has monitors", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    interface StatusField extends DetailFieldProps {
      showIf?: (item: Incident) => boolean;
    }

    const statusField: StatusField | undefined = latestProps<
      CardModelDetailProps & {
        modelDetailProps: { fields: Array<StatusField> };
      }
    >("CardModelDetail:Affected Resources").modelDetailProps.fields.find(
      (field: StatusField) => {
        return field.title === "Change Monitor Status to";
      },
    );

    expect(statusField?.field).toEqual({
      changeMonitorStatusTo: { name: true, color: true },
    });

    const withMonitor: Incident = new Incident();
    withMonitor.monitors = [new Monitor()];

    expect(statusField!.showIf!(withMonitor)).toBe(true);
    expect(statusField!.showIf!(new Incident())).toBe(false);

    // None picked: the monitors keep their status, and the card says so.
    const rendered: RenderResult = render(
      statusField!.getElement!(withMonitor),
    );

    expect(rendered.container).toHaveTextContent("Monitors keep their status.");
  });

  test("the header lists affected monitors as links, with a count past two", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const buildMonitor: (id: string, name: string) => Monitor = (
      id: string,
      name: string,
    ): Monitor => {
      const monitor: Monitor = new Monitor();
      monitor.id = new ObjectID(id);
      monitor.name = name;
      return monitor;
    };

    const incident: Incident = new Incident();
    incident.monitors = [buildMonitor(MONITOR_ID, "checkout-api")];

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Affected Resources")
        .modelDetailProps.onItemLoaded!(incident);
    });

    let monitorFact: EventStatusFact | undefined = factsOf(INCIDENT_CASE).find(
      (fact: EventStatusFact) => {
        return fact.label === "Monitor";
      },
    );

    expect(monitorFact).toBeDefined();

    const single: ReturnType<typeof render> = render(<>{monitorFact!.value}</>);
    const link: HTMLElement = within(single.container).getByRole("link", {
      name: "checkout-api",
    });

    expect(link.getAttribute("href")).toContain(MONITOR_ID);
    single.unmount();

    incident.monitors = [
      buildMonitor(MONITOR_ID, "checkout-api"),
      buildMonitor("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2", "payments-api"),
      buildMonitor("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb3", "search-api"),
      buildMonitor("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb4", "cart-api"),
    ];

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Affected Resources")
        .modelDetailProps.onItemLoaded!(incident);
    });

    monitorFact = factsOf(INCIDENT_CASE).find((fact: EventStatusFact) => {
      return fact.label === "Monitors";
    });

    const several: ReturnType<typeof render> = render(
      <>{monitorFact!.value}</>,
    );

    // Two by name, one under another, then how many more.
    const list: HTMLElement = within(several.container).getByTestId(
      "event-monitor-links",
    );

    expect(list).toHaveClass("flex", "flex-col");
    expect(
      within(list)
        .getAllByRole("link")
        .map((monitorLink: HTMLElement): string => {
          return monitorLink.textContent || "";
        }),
    ).toEqual(["checkout-api", "payments-api"]);
    expect(list.lastElementChild).toHaveTextContent("+2 more");
    expect(list.lastElementChild).toHaveClass("text-gray-500");
    // No comma glued between two names that wrap.
    expect(list.textContent).not.toContain(",");
  });

  test("an incident with no monitors gets no monitor fact", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Affected Resources")
        .modelDetailProps.onItemLoaded!(new Incident());
    });

    expect(factLabelsOf(INCIDENT_CASE)).not.toContain("Monitor");
    expect(factLabelsOf(INCIDENT_CASE)).not.toContain("Monitors");
  });

  test("the header says how many alerts are linked, as a link to them, and nothing while none is", async () => {
    let linkedAlertCount: number = 0;
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });
    getItemMock.mockImplementation(() => {
      const incident: Incident = INCIDENT_CASE.buildEvent() as Incident;
      incident.linkedAlertCount = linkedAlertCount;
      return Promise.resolve(incident);
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    expect(factLabelsOf(INCIDENT_CASE)).not.toContain("Linked Alerts");

    // Each read of the page brings the count as it is by then.
    for (const { count, words } of [
      { count: 1, words: "1 alert" },
      { count: 3, words: "3 alerts" },
    ]) {
      linkedAlertCount = count;
      await act(async (): Promise<void> => {
        await latestProps<ChangeStateProps>(
          INCIDENT_CASE.changeStateKey,
        ).onActionComplete();
      });

      const linked: EventStatusFact | undefined = factsOf(INCIDENT_CASE).find(
        (fact: EventStatusFact): boolean => {
          return fact.label === "Linked Alerts";
        },
      );
      const drawn: ReturnType<typeof render> = render(<>{linked!.value}</>);
      expect(drawn.container).toHaveTextContent(words);
      expect(
        within(drawn.container).getByRole("link", { name: words }),
      ).toHaveAttribute(
        "href",
        expect.stringContaining(`/incidents/${EVENT_ID}/alerts`),
      );
      drawn.unmount();
    }
  });

  test("a role change refreshes only the feed", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const readsBefore: number = countItemReads();
    const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
      "Feed",
    ).refreshToken;

    await act(async () => {
      await latestProps<{ onMemberChange: () => Promise<void> }>(
        "Roles",
      ).onMemberChange();
    });

    expect(countItemReads()).toBe(readsBefore);
    expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
      feedTokenBefore + 1,
    );
    expect(mountCounts["Roles"]).toBe(1);
  });

  test("resending subscriber notifications re-reads only the details card", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const details: CardModelDetailProps = latestProps<CardModelDetailProps>(
      "CardModelDetail:Incident Details",
    );
    const refresherBefore: boolean | undefined = details.refresher;
    const statusField: DetailFieldProps | undefined =
      details.modelDetailProps.fields.find((field: DetailFieldProps) => {
        return field.title === "Subscriber Notification Status";
      });

    const incident: Incident = new Incident();
    incident.subscriberNotificationStatusOnIncidentCreated =
      StatusPageSubscriberNotificationStatus.Failed;

    render(statusField!.getElement!(incident));

    const readsBefore: number = countItemReads();

    await act(async () => {
      latestProps<ResendStatusProps>(
        "SubscriberNotificationStatus",
      ).onResendNotification({ isToAllStatusPages: false });
    });

    await waitFor(() => {
      expect(
        latestProps<CardModelDetailProps>("CardModelDetail:Incident Details")
          .refresher,
      ).toBe(!refresherBefore);
    });

    // Retry: back to Pending, and the server goes on with who was not sent it.
    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    expect(
      (updateByIdMock.mock.calls[0]![0] as { data: Record<string, unknown> })
        .data,
    ).toEqual({
      subscriberNotificationStatusOnIncidentCreated:
        StatusPageSubscriberNotificationStatus.Pending,
      subscriberNotificationStatusMessage:
        IncidentCreatedResend.retryQueuedMessage,
    });
    expect(createOrUpdateMock).not.toHaveBeenCalled();
    expect(countItemReads()).toBe(readsBefore);
    expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
  });

  test("resending to every status page asks the server to, and re-reads only the details card", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });
    createOrUpdateMock.mockResolvedValue({});

    INCIDENT_CASE.renderPage();
    await waitForPage();

    const refresherBefore: boolean | undefined =
      latestProps<CardModelDetailProps>(
        "CardModelDetail:Incident Details",
      ).refresher;

    renderStatusField();

    await act(async () => {
      latestProps<ResendStatusProps>(
        "SubscriberNotificationStatus",
      ).onResendNotification({ isToAllStatusPages: true });
    });

    await waitFor(() => {
      expect(
        latestProps<CardModelDetailProps>("CardModelDetail:Incident Details")
          .refresher,
      ).toBe(!refresherBefore);
    });

    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(createOrUpdateMock).toHaveBeenCalledTimes(1);

    const request: {
      model: Incident;
      modelType: unknown;
      formType: FormType;
      miscDataProps: Record<string, unknown>;
    } = createOrUpdateMock.mock.calls[0]![0] as {
      model: Incident;
      modelType: unknown;
      formType: FormType;
      miscDataProps: Record<string, unknown>;
    };

    expect(request.modelType).toBe(Incident);
    expect(request.formType).toBe(FormType.Update);
    expect(request.model._id?.toString()).toBe(EVENT_ID);
    expect(request.model.subscriberNotificationStatusOnIncidentCreated).toBe(
      StatusPageSubscriberNotificationStatus.Pending,
    );
    expect(request.miscDataProps).toEqual(
      IncidentCreatedResend.getMiscDataProps(),
    );
  });

  test("offers Resend after a success, confirmed with who this incident reaches now", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    renderStatusField();

    const confirmation: {
      resendDescription: string;
      retryDescription: string;
      retryStartsOverDescription?: string;
      retryToAllStatusPagesLabel?: string;
      retryToAllStatusPagesDescription?: string;
      audience: ReactElement;
    } = latestProps<{
      resendConfirmation: {
        resendDescription: string;
        retryDescription: string;
        retryStartsOverDescription?: string;
        retryToAllStatusPagesLabel?: string;
        retryToAllStatusPagesDescription?: string;
        audience: ReactElement;
      };
    }>("SubscriberNotificationStatus").resendConfirmation;

    expect(confirmation.resendDescription).toBe(
      SubscriberNotificationResendCopy.incidentCreatedResendDescription,
    );
    expect(confirmation.retryDescription).toBe(
      SubscriberNotificationResendCopy.incidentCreatedRetryDescription,
    );
    expect(confirmation.retryStartsOverDescription).toBe(
      SubscriberNotificationResendCopy.incidentCreatedRetryStartsOverDescription,
    );
    expect(confirmation.retryToAllStatusPagesLabel).toBe(
      SubscriberNotificationResendCopy.incidentCreatedRetryToAllStatusPagesLabel,
    );
    expect(confirmation.retryToAllStatusPagesDescription).toBe(
      SubscriberNotificationResendCopy.incidentCreatedResendToAllStatusPagesDescription,
    );

    const audienceProps: {
      request: { incidentId: { toString: () => string } };
    } = confirmation.audience.props as {
      request: { incidentId: { toString: () => string } };
    };

    expect(audienceProps.request.incidentId.toString()).toBe(EVENT_ID);
    expect(audienceProps.request).not.toHaveProperty(
      "excludeStatusPagesNotifiedOnCreation",
    );
  });

  /*
   * Retry resumes after the pages already sent it in full, so its
   * confirmation's "Will notify" must not list them: it asks for the audience
   * without them. Resend, and Retry to every page, keep the full one.
   */
  test("Retry's confirmation shows who Retry reaches: without the pages already sent it in full", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    renderStatusField();

    const confirmation: { retryAudience?: ReactElement } = latestProps<{
      resendConfirmation: { retryAudience?: ReactElement };
    }>("SubscriberNotificationStatus").resendConfirmation;

    const retryAudienceProps: {
      request: {
        incidentId: { toString: () => string };
        excludeStatusPagesNotifiedOnCreation?: boolean;
      };
    } = confirmation.retryAudience!.props as {
      request: {
        incidentId: { toString: () => string };
        excludeStatusPagesNotifiedOnCreation?: boolean;
      };
    };

    expect(retryAudienceProps.request.incidentId.toString()).toBe(EVENT_ID);
    expect(
      retryAudienceProps.request.excludeStatusPagesNotifiedOnCreation,
    ).toBe(true);
  });

  /*
   * Retry and Resend write the notification's status. A role that may not
   * is offered neither - the details card used to offer them to everyone,
   * read-only viewers included, and let the server refuse.
   */
  test.each([[[Permission.Viewer]], [[Permission.IncidentViewer]], [[]]])(
    "a user with %j is offered neither Resend nor Retry",
    async (permissions: Array<Permission>) => {
      currentPermissions = permissions;
      serve(INCIDENT_CASE, {
        timeline: REOPENED_TIMELINE,
      });

      INCIDENT_CASE.renderPage();
      await waitForPage();

      renderStatusField();

      const statusProps: {
        onResendNotification?: unknown;
        resendConfirmation?: unknown;
      } = latestProps<{
        onResendNotification?: unknown;
        resendConfirmation?: unknown;
      }>("SubscriberNotificationStatus");

      expect(statusProps.onResendNotification).toBeUndefined();
      expect(statusProps.resendConfirmation).toBeUndefined();
    },
  );

  test.each([
    [[Permission.IncidentMember]],
    [[Permission.EditProjectIncident]],
  ])(
    "a user with %j is offered them",
    async (permissions: Array<Permission>) => {
      currentPermissions = permissions;
      serve(INCIDENT_CASE, {
        timeline: REOPENED_TIMELINE,
      });

      INCIDENT_CASE.renderPage();
      await waitForPage();

      renderStatusField();

      const statusProps: {
        onResendNotification?: unknown;
        resendConfirmation?: unknown;
      } = latestProps<{
        onResendNotification?: unknown;
        resendConfirmation?: unknown;
      }>("SubscriberNotificationStatus");

      expect(statusProps.onResendNotification).toBeDefined();
      expect(statusProps.resendConfirmation).toBeDefined();
    },
  );

  /*
   * The details card is stubbed, so the status row is rendered here from the
   * card's latest props, the way the real card renders it on every page
   * render.
   */
  type RenderStatusFieldFunction = () => RenderResult;

  const renderStatusField: RenderStatusFieldFunction = (): RenderResult => {
    const statusField: DetailFieldProps | undefined =
      latestProps<CardModelDetailProps>(
        "CardModelDetail:Incident Details",
      ).modelDetailProps.fields.find((field: DetailFieldProps) => {
        return field.title === "Subscriber Notification Status";
      });

    const incident: Incident = new Incident();
    incident.subscriberNotificationStatusOnIncidentCreated =
      StatusPageSubscriberNotificationStatus.Failed;

    return render(statusField!.getElement!(incident));
  };

  type ResendFunction = () => Promise<void>;

  const resend: ResendFunction = async (): Promise<void> => {
    await act(async () => {
      latestProps<ResendStatusProps>(
        "SubscriberNotificationStatus",
      ).onResendNotification({ isToAllStatusPages: false });
    });
    await flush();
  };

  test("a failed resend shows under the notification status, not as a refresh failure", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    let status: RenderResult = renderStatusField();

    updateByIdMock.mockImplementationOnce(() => {
      return Promise.reject(new Error("Not allowed"));
    });

    await resend();

    status.unmount();
    status = renderStatusField();

    expect(within(status.container).getByRole("alert")).toHaveTextContent(
      "Could not resend notifications: Not allowed",
    );
    // It is the only alert: the page's refresh banner did not claim it.
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.queryByText(/Could not refresh this incident/)).toBeNull();
    expect(
      screen.getByTestId("stub-InvestigationHeaderReader"),
    ).toBeInTheDocument();
    expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
  });

  test("a successful page refresh keeps the resend error, and a successful resend clears it", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    let status: RenderResult = renderStatusField();

    updateByIdMock.mockImplementationOnce(() => {
      return Promise.reject(new Error("Not allowed"));
    });

    await resend();

    // A refresh does not retry the resend, so it must not hide that it failed.
    const readsBefore: number = countItemReads();

    act(() => {
      latestProps<ChangeStateProps>(
        INCIDENT_CASE.changeStateKey,
      ).onActionComplete();
    });

    await waitFor(() => {
      expect(countItemReads()).toBe(readsBefore + 1);
    });
    await flush();

    status.unmount();
    status = renderStatusField();

    expect(within(status.container).getByRole("alert")).toHaveTextContent(
      "Could not resend notifications: Not allowed",
    );

    // Resending again, successfully, clears it.
    await resend();

    status.unmount();
    status = renderStatusField();

    expect(updateByIdMock).toHaveBeenCalledTimes(2);
    expect(within(status.container).queryByRole("alert")).toBeNull();
  });

  test("a failed resend belongs to its incident and is not shown on the next one", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    const view: RenderResult = INCIDENT_CASE.renderPage();
    await waitForPage();

    let status: RenderResult = renderStatusField();

    updateByIdMock.mockImplementationOnce(() => {
      return Promise.reject(new Error("Not allowed"));
    });

    await resend();

    status.unmount();
    status = renderStatusField();

    // Shown for the incident it failed on...
    expect(within(status.container).getByRole("alert")).toHaveTextContent(
      "Could not resend notifications: Not allowed",
    );

    status.unmount();

    // ...and gone once the reader is on another incident.
    currentEventId = OTHER_EVENT_ID;
    view.rerender(INCIDENT_CASE.pageElement());

    await waitFor(() => {
      expect(
        stubsRenderedWithId(OTHER_EVENT_ID).includes(
          "InvestigationHeaderReader",
        ),
      ).toBe(true);
    });

    status = renderStatusField();

    expect(within(status.container).queryByRole("alert")).toBeNull();
  });

  test("header facts reported for the previous incident never show on the next", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    const view: RenderResult = INCIDENT_CASE.renderPage();
    await waitForPage();

    const previousRoles: RolesCardProps = latestProps<RolesCardProps>("Roles");
    const previousResources: CardModelDetailProps =
      latestProps<CardModelDetailProps>("CardModelDetail:Affected Resources");

    const withMonitor: Incident = new Incident();
    const monitor: Monitor = new Monitor();
    monitor.id = new ObjectID(MONITOR_ID);
    monitor.name = "checkout-api";
    withMonitor.monitors = [monitor];

    act(() => {
      previousRoles.onRolesLoaded(EVENT_ID, rolesReport("Maya Chen"));
      previousResources.modelDetailProps.onItemLoaded!(withMonitor);
    });

    expect(factLabelsOf(INCIDENT_CASE)).toEqual([
      "Incident Commander",
      "Monitor",
    ]);

    const otherItem: Deferred<Incident | Alert> = createDeferred<
      Incident | Alert
    >();

    getItemMock.mockImplementation((...args: Array<unknown>) => {
      return itemRequestId(args) === OTHER_EVENT_ID
        ? otherItem.promise
        : Promise.resolve(INCIDENT_CASE.buildEvent());
    });

    currentEventId = OTHER_EVENT_ID;
    view.rerender(INCIDENT_CASE.pageElement());
    await flush();

    // The previous incident's cards report in late, after the switch.
    act(() => {
      previousRoles.onRolesLoaded(EVENT_ID, rolesReport("Sam Rivera"));
      previousResources.modelDetailProps.onItemLoaded!(withMonitor);
    });

    await act(async () => {
      otherItem.resolve(INCIDENT_CASE.buildEvent("Major"));
    });

    await waitFor(() => {
      expect(severityInHeader(INCIDENT_CASE)).toBe("Major");
    });

    // Every header render for the new incident carried only its own facts.
    for (const props of propsHistory<
      ChangeStateProps & Record<string, unknown>
    >(INCIDENT_CASE.changeStateKey)) {
      if ((props["incidentId"] as ObjectID).toString() !== OTHER_EVENT_ID) {
        continue;
      }

      expect(
        (props.facts || []).map((fact: EventStatusFact) => {
          return fact.label;
        }),
      ).toEqual([]);
    }

    // Its own roles card still reports in as usual.
    act(() => {
      latestProps<RolesCardProps>("Roles").onRolesLoaded(
        OTHER_EVENT_ID,
        rolesReport("Alex Kim"),
      );
    });

    expect(
      factValueProps(factsOf(INCIDENT_CASE)[0]).members?.map(
        (member: { name: string }) => {
          return member.name;
        },
      ),
    ).toEqual(["Alex Kim"]);
  });

  /*
   * The alert card's counterpart: Incident.monitors is ManyToMany and was
   * always read and shown here, so the two cards agree on what an affected
   * monitor looks like.
   */
  test("the Affected Resources card reads the incident's monitors and lists them under Monitors", async () => {
    serve(INCIDENT_CASE, {
      timeline: REOPENED_TIMELINE,
    });

    INCIDENT_CASE.renderPage();
    await waitForPage();

    expect(resourcesDisplayField().field?.["monitors"]).toEqual({
      name: true,
      _id: true,
    });

    const incident: Incident = new Incident();
    incident.monitors = [namedMonitor("Developer portal")];

    const view: RenderResult = renderResourcesDisplay(incident);
    const grid: HTMLElement = within(view.container).getByTestId(
      "affected-resources-grid",
    );

    expect(within(view.container).queryByText("No resources affected.")).toBe(
      null,
    );
    expect(within(grid).getByText("Monitors")).toBeInTheDocument();
    expect(within(grid).getByTestId("monitor-element")).toHaveTextContent(
      "Developer portal",
    );
  });
});

describe("alert-only behaviour", () => {
  test("the header shows the monitor and episode once the details card has read them", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });

    ALERT_CASE.renderPage();
    await waitForPage();

    expect(factLabelsOf(ALERT_CASE)).toEqual([]);

    const alert: Alert = new Alert();
    const monitor: Monitor = new Monitor();
    monitor.id = new ObjectID(MONITOR_ID);
    monitor.name = "checkout-api";
    alert.monitor = monitor;

    const episode: AlertEpisode = new AlertEpisode();
    episode.id = new ObjectID("cccccccc-cccc-4ccc-8ccc-ccccccccccc1");
    episode.title = "Checkout errors across regions";
    alert.alertEpisode = episode;

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
        .modelDetailProps.onItemLoaded!(alert);
    });

    expect(factLabelsOf(ALERT_CASE)).toEqual(["Monitor", "Episode"]);

    const facts: Array<EventStatusFact> = factsOf(ALERT_CASE);
    const rendered: ReturnType<typeof render> = render(
      <>
        {facts[0]!.value}
        {facts[1]!.value}
      </>,
    );

    // Links to their pages, drawn as an incident's header draws its monitors.
    const monitorLink: HTMLElement = within(
      within(rendered.container).getByTestId("event-monitor-links"),
    ).getByRole("link", { name: "checkout-api" });
    const episodeLink: HTMLElement = within(
      within(rendered.container).getByTestId("event-episode-links"),
    ).getByRole("link", { name: "Checkout errors across regions" });

    expect(monitorLink.getAttribute("href")).toContain(MONITOR_ID);
    expect(episodeLink.getAttribute("href")).toContain(
      "cccccccc-cccc-4ccc-8ccc-ccccccccccc1",
    );
    for (const factLink of [monitorLink, episodeLink]) {
      expect(factLink).toHaveClass("text-indigo-600", "hover:underline");
    }
  });

  test("an alert outside any episode gets no episode fact", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });

    ALERT_CASE.renderPage();
    await waitForPage();

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
        .modelDetailProps.onItemLoaded!(new Alert());
    });

    expect(factLabelsOf(ALERT_CASE)).toEqual([]);
  });

  test("names its owners first, before its monitor and episode, and no commander: alerts have no roles", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });
    ownersAnswer = [
      ownerTeam("Payments", "ffffffff-ffff-4fff-8fff-fffffffffff3"),
    ];

    ALERT_CASE.renderPage();
    await waitForPage();

    const alert: Alert = new Alert();
    const monitor: Monitor = new Monitor();
    monitor.id = new ObjectID(MONITOR_ID);
    monitor.name = "checkout-api";
    alert.monitor = monitor;

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
        .modelDetailProps.onItemLoaded!(alert);
    });

    expect(factLabelsOf(ALERT_CASE)).toEqual(["Owners", "Monitor"]);
    expect(screen.queryByTestId("stub-Roles")).toBeNull();
  });

  test("hands the header who raised it, read with the alert's own row", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });
    getItemMock.mockImplementation(() => {
      const alert: Alert = ALERT_CASE.buildEvent() as Alert;
      const probe: Probe = new Probe();
      probe.name = "Probe EU";
      alert.createdByProbe = probe;
      return Promise.resolve(alert);
    });

    ALERT_CASE.renderPage();
    await waitForPage();

    expect(
      latestProps<ChangeStateProps>(ALERT_CASE.changeStateKey).openedBy?.probe
        ?.name,
    ).toBe("Probe EU");
  });

  test("the read behind the header's monitor and episode never selects columns a relation query cannot read", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });

    ALERT_CASE.renderPage();
    await waitForPage();

    expect(
      (
        latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
          .modelDetailProps as unknown as {
          selectMoreFields: Record<string, unknown>;
        }
      ).selectMoreFields,
    ).toEqual(
      expect.objectContaining({
        monitor: { name: true, _id: true },
        alertEpisode: { title: true, _id: true },
        // Set though the episode does not come back: a private one.
        alertEpisodeId: true,
      }),
    );
  });

  test("an alert in an episode the reader may not see says so, and names nothing of it", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });

    ALERT_CASE.renderPage();
    await waitForPage();

    const alert: Alert = new Alert();
    alert.alertEpisodeId = new ObjectID("cccccccc-cccc-4ccc-8ccc-ccccccccccc1");

    act(() => {
      latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
        .modelDetailProps.onItemLoaded!(alert);
    });

    expect(factLabelsOf(ALERT_CASE)).toEqual(["Episode"]);
    expect(factNamed(ALERT_CASE, "Episode")?.value).toBe(
      "In a private episode",
    );
  });

  /*
   * With two columns the monitor leads Affected Resources, beside the feed
   * and in sight with the header: said in both places it was said twice.
   */
  test("beside its Affected Resources the header leaves the monitor to that card, and names it where the card is far below", async () => {
    const widthBefore: number = window.innerWidth;
    const resizeTo: (width: number) => void = (width: number): void => {
      act(() => {
        window.innerWidth = width;
        window.dispatchEvent(new Event("resize"));
      });
    };

    try {
      window.innerWidth = 1280;
      serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });

      ALERT_CASE.renderPage();
      await waitForPage();

      const alert: Alert = new Alert();
      alert.monitor = namedMonitor("checkout-api");
      const episode: AlertEpisode = new AlertEpisode();
      episode.id = new ObjectID("cccccccc-cccc-4ccc-8ccc-ccccccccccc1");
      episode.title = "Checkout errors across regions";
      alert.alertEpisode = episode;

      act(() => {
        latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
          .modelDetailProps.onItemLoaded!(alert);
      });

      expect(factLabelsOf(ALERT_CASE)).toEqual(["Episode"]);

      resizeTo(1279);
      expect(factLabelsOf(ALERT_CASE)).toEqual(["Monitor", "Episode"]);

      resizeTo(1280);
      expect(factLabelsOf(ALERT_CASE)).toEqual(["Episode"]);
    } finally {
      window.innerWidth = widthBefore;
    }
  });

  test("the monitor and episode reported for the previous alert never show on the next", async () => {
    serve(ALERT_CASE, { timeline: REOPENED_TIMELINE });

    const view: RenderResult = ALERT_CASE.renderPage();
    await waitForPage();

    const previousDetails: CardModelDetailProps =
      latestProps<CardModelDetailProps>("CardModelDetail:Alert Details");

    const previousAlert: Alert = new Alert();
    const monitor: Monitor = new Monitor();
    monitor.id = new ObjectID(MONITOR_ID);
    monitor.name = "checkout-api";
    previousAlert.monitor = monitor;

    const episode: AlertEpisode = new AlertEpisode();
    episode.id = new ObjectID("cccccccc-cccc-4ccc-8ccc-ccccccccccc1");
    episode.title = "Checkout errors across regions";
    previousAlert.alertEpisode = episode;

    act(() => {
      previousDetails.modelDetailProps.onItemLoaded!(previousAlert);
    });

    expect(factLabelsOf(ALERT_CASE)).toEqual(["Monitor", "Episode"]);

    const otherItem: Deferred<Incident | Alert> = createDeferred<
      Incident | Alert
    >();

    getItemMock.mockImplementation((...args: Array<unknown>) => {
      return itemRequestId(args) === OTHER_EVENT_ID
        ? otherItem.promise
        : Promise.resolve(ALERT_CASE.buildEvent());
    });

    currentEventId = OTHER_EVENT_ID;
    view.rerender(ALERT_CASE.pageElement());
    await flush();

    // The previous alert's details card reports in late, after the switch.
    act(() => {
      previousDetails.modelDetailProps.onItemLoaded!(previousAlert);
    });

    await act(async () => {
      otherItem.resolve(ALERT_CASE.buildEvent("Major"));
    });

    await waitFor(() => {
      expect(severityInHeader(ALERT_CASE)).toBe("Major");
    });

    for (const props of propsHistory<
      ChangeStateProps & Record<string, unknown>
    >(ALERT_CASE.changeStateKey)) {
      if ((props["alertId"] as ObjectID).toString() !== OTHER_EVENT_ID) {
        continue;
      }

      expect(
        (props.facts || []).map((fact: EventStatusFact) => {
          return fact.label;
        }),
      ).toEqual([]);
    }
  });

  /*
   * An alert is raised on one monitor (Alert.monitor, singular, set when the
   * alert is created), and the alert's "created" feed item lists that
   * monitor under Resources Affected. The Affected Resources card used to
   * hide monitors and never read the relation, so an alert raised on the
   * "Developer portal" monitor said "No resources affected." right beside a
   * feed item naming that monitor.
   */
  describe("the Affected Resources card", () => {
    beforeEach(async () => {
      serve(ALERT_CASE, {
        timeline: REOPENED_TIMELINE,
      });

      ALERT_CASE.renderPage();
      await waitForPage();
    });

    test("reads the alert's monitor alongside the other resources", () => {
      const select: Record<string, unknown> =
        resourcesDisplayField().field || {};

      expect(select["monitor"]).toEqual({ name: true, _id: true });
      expect(select).toEqual(
        expect.objectContaining({
          hosts: { name: true, _id: true },
          services: { name: true, _id: true, serviceColor: true },
          serviceLevelObjectives: { name: true, _id: true },
        }),
      );
    });

    test("lists the monitor an alert was raised on under Monitors, never 'No resources affected.'", () => {
      const alert: Alert = new Alert();
      alert.monitor = namedMonitor("Developer portal");

      const view: RenderResult = renderResourcesDisplay(alert);

      expect(
        within(view.container).queryByText("No resources affected."),
      ).toBeNull();

      const grid: HTMLElement = within(view.container).getByTestId(
        "affected-resources-grid",
      );

      expect(grid.children).toHaveLength(1);
      expect(within(grid).getByText("Monitors")).toBeInTheDocument();
      expect(
        within(grid).getByTestId("affected-resource-item"),
      ).toHaveAttribute("title", "Developer portal");
      expect(within(grid).getByTestId("monitor-element")).toHaveTextContent(
        "Developer portal",
      );
      // One category counts itself in its heading; no total line above it.
      expect(
        within(grid).getByRole("heading", { level: 3, name: "Monitors 1" }),
      ).toBeVisible();
      expect(
        within(view.container).queryByTestId("affected-resources-summary"),
      ).toBeNull();
    });

    // The monitor is what raised the alert, and the first thing looked for.
    test.each([
      [
        "a service",
        (alert: Alert): void => {
          alert.services = [namedService("Checkout")];
        },
        "Services",
        "Checkout",
      ],
      [
        "an SLO",
        (alert: Alert): void => {
          alert.serviceLevelObjectives = [namedSlo("Checkout availability")];
        },
        "SLOs",
        "Checkout availability",
      ],
    ])(
      "lists the monitor first, and %s after it",
      (
        _linked: string,
        link: (alert: Alert) => void,
        heading: string,
        name: string,
      ) => {
        const alert: Alert = new Alert();
        alert.monitor = namedMonitor("Developer portal");
        link(alert);

        const view: RenderResult = renderResourcesDisplay(alert);
        const grid: HTMLElement = within(view.container).getByTestId(
          "affected-resources-grid",
        );
        const categories: Array<HTMLElement> = Array.from(
          grid.children,
        ) as Array<HTMLElement>;

        expect(categories).toHaveLength(2);
        expect(within(categories[0]!).getByText("Monitors")).toBeVisible();
        expect(
          within(categories[0]!).getByText("Developer portal"),
        ).toBeVisible();
        expect(within(categories[1]!).getByText(heading)).toBeVisible();
        expect(within(categories[1]!).getByText(name)).toBeVisible();
      },
    );

    test("an alert with no monitor and nothing else is still 'No resources affected.'", () => {
      const view: RenderResult = renderResourcesDisplay(new Alert());

      expect(
        within(view.container).getByText("No resources affected."),
      ).toBeVisible();
      expect(
        within(view.container).queryByTestId("affected-resources-grid"),
      ).toBeNull();
      expect(within(view.container).queryByTestId("monitor-element")).toBe(
        null,
      );
    });

    /*
     * Alert.monitor is a single relation, so it is edited with a dropdown of
     * its own above the picker (as on the Create page), never as a picker
     * chip. ModelForm loads and saves only the fields registered here.
     */
    test("its edit form offers the monitor in a dropdown of its own, above the picker", () => {
      const formFields: Array<ResourcesFormFieldProps> =
        resourcesCard().formFields;
      const keysOf: (field: ResourcesFormFieldProps) => Array<string> = (
        field: ResourcesFormFieldProps,
      ): Array<string> => {
        return Object.keys(field.field || {});
      };

      const formKeys: Array<string> = formFields.flatMap(keysOf);

      // The singular relation, never the incident's plural list.
      expect(formKeys).not.toContain("monitors");
      /*
       * The lock is read by the page, not registered: ModelForm submits every
       * registered field, and nobody may update this column.
       */
      expect(formKeys).not.toContain("isCreatedAutomatically");

      const visibleFields: Array<ResourcesFormFieldProps> = formFields.filter(
        (field: ResourcesFormFieldProps): boolean => {
          return !field.showIf || field.showIf({});
        },
      );
      const hiddenFields: Array<ResourcesFormFieldProps> = formFields.filter(
        (field: ResourcesFormFieldProps): boolean => {
          return Boolean(field.showIf) && !field.showIf!({});
        },
      );

      // The monitor dropdown first, then the resource picker on hosts.
      expect(visibleFields.map(keysOf)).toEqual([["monitor"], ["hosts"]]);

      const monitorField: ResourcesFormFieldProps = visibleFields[0]!;

      expect(monitorField.title).toBe("Monitor");
      expect(monitorField.fieldType).toBe(FormFieldSchemaType.Dropdown);
      expect(monitorField.dropdownModal).toEqual({
        type: Monitor,
        labelField: "name",
        valueField: "_id",
      });
      expect(monitorField.required).toBe(false);
      /*
       * The Create page's placeholder: the dashboard translates it by its
       * English text, and every locale has this spelling.
       */
      expect(monitorField.placeholder).toBe("Select Monitor");

      const pickerField: ResourcesFormFieldProps = visibleFields[1]!;

      // Read as a pair with the dropdown above it.
      expect(pickerField.title).toBe("Other Affected Resources");
      expect(pickerField.fieldType).toBe(FormFieldSchemaType.CustomComponent);
      /*
       * Hidden registrations so the form still loads the other relations -
       * the alert's network devices (issue #5341) right after its hosts.
       */
      expect(hiddenFields.flatMap(keysOf)).toEqual([
        "networkDevices",
        "kubernetesClusters",
        "dockerHosts",
        "podmanHosts",
        "proxmoxClusters",
        "openStackClouds",
        "vmwareVCenters",
        "xcpNgPools",
        "cephClusters",
        "storageArrays",
        "dockerSwarmClusters",
        "iotFleets",
        "databaseServers",
        "cloudResources",
        "services",
      ]);

      // The picker does not offer monitors: the dropdown is the one place.
      render(pickerField.getCustomElement!({}, {}));

      const picker: {
        monitors?: unknown;
        resourceTypes?: Array<string>;
        monitorFieldTitle?: string;
      } = latestProps<{
        monitors?: unknown;
        resourceTypes?: Array<string>;
        monitorFieldTitle?: string;
      }>("AffectedResourcesPicker");

      expect(picker.monitors).toBeUndefined();
      expect(picker.resourceTypes).toContain("Host");
      expect(picker.resourceTypes).toContain("NetworkDevice");
      expect(picker.resourceTypes).not.toContain("Monitor");
      // A search that matches monitors says they are picked in the dropdown.
      expect(picker.monitorFieldTitle).toBe("Monitor");
    });

    test("says it covers monitors", () => {
      expect(resourcesCard().cardProps.description).toBe(
        "Monitors, services, infrastructure and SLOs this alert affects.",
      );
    });
  });

  /*
   * An alert raised automatically keeps the monitor it was raised with, and
   * the server refuses to set, change or clear it (AlertService.
   * onBeforeUpdate). Raised by a monitor, the alert shows that monitor
   * locked, with the reason; raised without one (an SLO burn-rate or
   * security-event alert, or one whose monitor was deleted), it has no
   * Monitor field at all. The page reads which case it is with its own row,
   * so the lock is known before any card renders.
   */
  describe("the Affected Resources card's monitor lock", () => {
    interface ServedAlert {
      isCreatedAutomatically: boolean;
      monitorId?: string | undefined;
    }

    type ServeAlertFunction = (served: ServedAlert) => void;

    const serveAlert: ServeAlertFunction = (served: ServedAlert): void => {
      serve(ALERT_CASE, {
        timeline: REOPENED_TIMELINE,
      });

      getItemMock.mockImplementation(() => {
        const alert: Alert = ALERT_CASE.buildEvent() as Alert;
        alert.isCreatedAutomatically = served.isCreatedAutomatically;

        if (served.monitorId) {
          alert.monitorId = new ObjectID(served.monitorId);
        }

        return Promise.resolve(alert);
      });
    };

    type MonitorFieldFunction = () => ResourcesFormFieldProps;

    const monitorField: MonitorFieldFunction = (): ResourcesFormFieldProps => {
      const field: ResourcesFormFieldProps | undefined =
        resourcesCard().formFields.find(
          (formField: ResourcesFormFieldProps): boolean => {
            return Boolean(formField.field?.["monitor"]);
          },
        );

      if (!field) {
        throw new Error("The Affected Resources form has no monitor field");
      }

      return field;
    };

    type IsMonitorFieldShownFunction = (values: unknown) => boolean;

    // What the form decides for the Monitor field, given its current values.
    const isMonitorFieldShown: IsMonitorFieldShownFunction = (
      values: unknown,
    ): boolean => {
      const field: ResourcesFormFieldProps = monitorField();

      return !field.showIf || field.showIf(values);
    };

    const LOCKED_DESCRIPTION: string =
      "This alert was raised by this monitor, which resolves it automatically when the monitor recovers, so it can't be moved to another monitor or removed.";

    test("the page reads whether the alert was raised automatically, and its monitor, with its own row", async () => {
      serveAlert({ isCreatedAutomatically: false });

      ALERT_CASE.renderPage();
      await waitForPage();

      const pageRead: { select: Record<string, unknown> } | undefined =
        getItemMock.mock.calls
          .map((call: Array<unknown>) => {
            return call[0] as { select: Record<string, unknown> };
          })
          .find((request: { select: Record<string, unknown> }): boolean => {
            return Boolean(request.select["telemetryQuery"]);
          });

      expect(pageRead).toBeDefined();
      expect(pageRead!.select["isCreatedAutomatically"]).toBe(true);
      expect(pageRead!.select["monitorId"]).toBe(true);
    });

    test("an alert its monitor raised shows the dropdown locked, and says why", async () => {
      serveAlert({ isCreatedAutomatically: true, monitorId: MONITOR_ID });

      ALERT_CASE.renderPage();
      await waitForPage();

      expect(isMonitorFieldShown({ monitor: MONITOR_ID })).toBe(true);
      expect(monitorField().disabled).toBe(true);
      expect(monitorField().description).toBe(LOCKED_DESCRIPTION);
    });

    test("a manual alert's monitor can be changed or cleared", async () => {
      serveAlert({ isCreatedAutomatically: false, monitorId: MONITOR_ID });

      ALERT_CASE.renderPage();
      await waitForPage();

      expect(isMonitorFieldShown({ monitor: MONITOR_ID })).toBe(true);
      // Cleared in the open form, it stays there to pick another.
      expect(isMonitorFieldShown({ monitor: null })).toBe(true);
      expect(monitorField().disabled).toBe(false);
      expect(monitorField().description).toBe(
        "Select the monitor affected by this alert.",
      );
    });

    test("a manual alert with no monitor can be given one", async () => {
      serveAlert({ isCreatedAutomatically: false });

      ALERT_CASE.renderPage();
      await waitForPage();

      expect(isMonitorFieldShown({})).toBe(true);
      expect(monitorField().disabled).toBe(false);
      expect(monitorField().description).toBe(
        "Select the monitor affected by this alert.",
      );
    });

    /*
     * Nothing to show, and nothing that may be picked: the field is left out
     * rather than shown empty and locked with a reason that names a monitor
     * the alert does not have.
     */
    test("an automatic alert with no monitor (an SLO burn-rate alert) has no Monitor field", async () => {
      serveAlert({ isCreatedAutomatically: true });

      ALERT_CASE.renderPage();
      await waitForPage();

      expect(isMonitorFieldShown({})).toBe(false);
      expect(isMonitorFieldShown({ monitor: null })).toBe(false);
      // Still registered: ModelForm loads it and saves back the null it holds.
      expect(monitorField().field).toEqual({ monitor: true });
    });

    /*
     * Saving the card can set, move or clear a manual alert's monitor. The
     * details card shows it (and reports it for the header's Monitor fact),
     * and the lock depends on the page's own row, so both are read again
     * without a reload. Here, an automatic alert's monitor was deleted while
     * the page was open: after the save, the row the page reads again has no
     * monitor, and the field locked on it is left out.
     */
    test("saving the card re-reads the details card, the page's lock and the feed", async () => {
      serveAlert({ isCreatedAutomatically: true, monitorId: MONITOR_ID });

      ALERT_CASE.renderPage();
      await waitForPage();

      expect(isMonitorFieldShown({})).toBe(true);
      expect(monitorField().disabled).toBe(true);

      const refresherBefore: boolean | undefined =
        latestProps<CardModelDetailProps>(
          "CardModelDetail:Alert Details",
        ).refresher;
      const feedTokenBefore: number = latestProps<{ refreshToken: number }>(
        "Feed",
      ).refreshToken;
      const readsBefore: number = countItemReads();

      // Its monitor was deleted, which leaves the alert's monitorId NULL.
      serveAlert({ isCreatedAutomatically: true });

      act(() => {
        latestProps<CardModelDetailProps>("CardModelDetail:Affected Resources")
          .onSaveSuccess!();
      });

      await waitFor(() => {
        expect(isMonitorFieldShown({})).toBe(false);
      });

      expect(
        latestProps<CardModelDetailProps>("CardModelDetail:Alert Details")
          .refresher,
      ).toBe(!refresherBefore);
      expect(latestProps<{ refreshToken: number }>("Feed").refreshToken).toBe(
        feedTokenBefore + 1,
      );
      // One background read of the page's own row, and nothing remounted.
      expect(countItemReads()).toBe(readsBefore + 1);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      expect(mountCounts["Feed"]).toBe(1);
    });
  });

  /*
   * The card's form fields, rendered in the real ModelForm its Edit modal
   * opens (EntityDropdown included), against the row as the API hands it to
   * the form: the monitor as `{ _id }` only.
   */
  describe("the Affected Resources edit form, rendered", () => {
    const OTHER_MONITOR_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2";
    const HOST_ID: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee1";
    const OTHER_HOST_ID: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2";

    const MONITOR_NAMES: Record<string, string> = {
      [MONITOR_ID]: "Developer portal",
      [OTHER_MONITOR_ID]: "Payments API",
    };

    let formLoadSelect: Record<string, unknown> | null = null;

    interface EditFormOptions {
      isCreatedAutomatically: boolean;
      // Whether the alert has a monitor. It has MONITOR_ID unless this is false.
      hasMonitor?: boolean | undefined;
    }

    type RenderEditFormFunction = (options: EditFormOptions) => Promise<void>;

    const renderEditForm: RenderEditFormFunction = async (
      options: EditFormOptions,
    ): Promise<void> => {
      const hasMonitor: boolean = options.hasMonitor !== false;

      serve(ALERT_CASE, {
        timeline: REOPENED_TIMELINE,
      });

      getItemMock.mockImplementation(() => {
        const alert: Alert = ALERT_CASE.buildEvent() as Alert;
        alert.isCreatedAutomatically = options.isCreatedAutomatically;

        if (hasMonitor) {
          alert.monitorId = new ObjectID(MONITOR_ID);
        }

        return Promise.resolve(alert);
      });

      ALERT_CASE.renderPage();
      await waitForPage();

      const fields: Array<ModelField<Alert>> = resourcesCard()
        .formFields as unknown as Array<ModelField<Alert>>;

      // The page has handed over its fields; only the form is needed now.
      cleanup();

      // The form is about wiring, not about who may edit which column.
      jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);

      formLoadSelect = null;

      getItemMock.mockImplementation((...args: Array<unknown>) => {
        formLoadSelect = (args[0] as { select: Record<string, unknown> })
          .select;

        return Promise.resolve(
          BaseModel.fromJSON(
            {
              _id: EVENT_ID,
              // The API answers a relation the row does not hold with null.
              monitor: hasMonitor ? { _id: MONITOR_ID } : null,
              hosts: [{ _id: HOST_ID }],
              services: [],
            },
            Alert,
          ) as Alert,
        );
      });

      getListMock.mockImplementation((...args: Array<unknown>) => {
        const request: {
          modelType: unknown;
          query: Record<string, unknown>;
        } = args[0] as {
          modelType: unknown;
          query: Record<string, unknown>;
        };

        if (request.modelType !== Monitor) {
          return Promise.resolve(listResult([]));
        }

        const idFilter: unknown = request.query["_id"];
        const ids: Array<string> =
          idFilter instanceof Includes
            ? (idFilter.values as Array<unknown>).map((id: unknown) => {
                return String(id);
              })
            : Object.keys(MONITOR_NAMES);

        return Promise.resolve(
          listResult(
            ids
              .filter((id: string): boolean => {
                return Boolean(MONITOR_NAMES[id]);
              })
              .map((id: string): Monitor => {
                const monitor: Monitor = new Monitor();
                monitor._id = id;
                monitor.name = MONITOR_NAMES[id]!;
                return monitor;
              }),
          ),
        );
      });

      createOrUpdateMock.mockResolvedValue({
        data: new Alert(),
        miscData: undefined,
      });

      render(
        <ModelForm<Alert>
          modelType={Alert}
          id="edit-alert-affected-resources"
          name="Affected Resources"
          fields={fields}
          formType={FormType.Update}
          modelIdToEdit={new ObjectID(EVENT_ID)}
          submitButtonText="Save Changes"
          onSuccess={() => {
            // asserted through createOrUpdateMock
          }}
        />,
      );

      if (hasMonitor) {
        await screen.findByText("Developer portal");
        return;
      }

      // No monitor name to wait for: the picker renders with the fields.
      await waitFor(() => {
        expect(propsHistory("AffectedResourcesPicker").length).toBeGreaterThan(
          0,
        );
      });
    };

    type SaveFunction = () => Promise<Alert>;

    const save: SaveFunction = async (): Promise<Alert> => {
      fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));

      await waitFor(() => {
        expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
      });

      return (createOrUpdateMock.mock.calls[0]![0] as { model: Alert }).model;
    };

    // The body ModelAPI.createOrUpdate sends for this model.
    type RequestBodyFunction = (model: Alert) => JSONObject;

    const requestBodyOf: RequestBodyFunction = (model: Alert): JSONObject => {
      return JSONFunctions.serialize(BaseModel.toJSON(model, Alert));
    };

    type MonitorButtonFunction = () => HTMLButtonElement;

    // The dropdown shows its selection as a button until it is opened.
    const monitorButton: MonitorButtonFunction = (): HTMLButtonElement => {
      const button: HTMLButtonElement | null = screen
        .getByText("Developer portal")
        .closest("button");

      if (!button) {
        throw new Error("The monitor dropdown shows no selection");
      }

      return button;
    };

    test("loads the monitor as an id and shows its name", async () => {
      await renderEditForm({ isCreatedAutomatically: false });

      expect(formLoadSelect).not.toBeNull();
      expect(formLoadSelect!["monitor"]).toBeTruthy();
      expect(monitorButton()).not.toBeDisabled();
    });

    test("saving without touching the monitor keeps it", async () => {
      await renderEditForm({ isCreatedAutomatically: false });

      const saved: Alert = await save();

      expect(saved.monitor?._id?.toString()).toBe(MONITOR_ID);
      expect(requestBodyOf(saved)["monitor"]).toEqual(
        expect.objectContaining({ _id: MONITOR_ID }),
      );
    });

    test("an edit to the other resources keeps the monitor", async () => {
      await renderEditForm({ isCreatedAutomatically: false });

      act(() => {
        latestProps<{ onChange: (payload: unknown) => void }>(
          "AffectedResourcesPicker",
        ).onChange([OTHER_HOST_ID]);
      });

      const saved: Alert = await save();

      expect(saved.monitor?._id?.toString()).toBe(MONITOR_ID);
      expect(
        (saved.hosts || []).map((host: BaseModel): string => {
          return String(host._id);
        }),
      ).toEqual([OTHER_HOST_ID]);
    });

    test("choosing another monitor saves the new one", async () => {
      await renderEditForm({ isCreatedAutomatically: false });

      fireEvent.click(monitorButton());
      fireEvent.click(
        await screen.findByRole("option", { name: /Payments API/ }),
      );

      const saved: Alert = await save();

      expect(saved.monitor?._id?.toString()).toBe(OTHER_MONITOR_ID);
      expect(requestBodyOf(saved)["monitor"]).toEqual(
        expect.objectContaining({ _id: OTHER_MONITOR_ID }),
      );
    });

    /*
     * Clear selection hands the form null. It has to reach the request as an
     * explicit null: an absent key would leave the monitor where it is.
     */
    test("clearing it saves the alert with no monitor", async () => {
      await renderEditForm({ isCreatedAutomatically: false });

      fireEvent.click(screen.getByRole("button", { name: "Clear selection" }));

      await waitFor(() => {
        expect(screen.queryByText("Developer portal")).toBeNull();
      });

      const saved: Alert = await save();
      const body: JSONObject = requestBodyOf(saved);

      expect(saved.monitor).toBeNull();
      expect(Object.prototype.hasOwnProperty.call(body, "monitor")).toBe(true);
      expect(body["monitor"]).toBeNull();
    });

    test("for an alert its monitor raised, the dropdown cannot be opened or cleared, and saving keeps the monitor", async () => {
      await renderEditForm({ isCreatedAutomatically: true });

      expect(monitorButton()).toBeDisabled();
      expect(screen.queryByRole("button", { name: "Clear selection" })).toBe(
        null,
      );
      expect(
        screen.getByText(/so it can't be moved to another monitor/),
      ).toBeInTheDocument();

      fireEvent.click(monitorButton());

      expect(screen.queryByRole("listbox")).toBeNull();
      expect(screen.queryByRole("option", { name: /Payments API/ })).toBeNull();

      const saved: Alert = await save();

      expect(saved.monitor?._id?.toString()).toBe(MONITOR_ID);
    });

    /*
     * An automatic alert raised without a monitor has no Monitor field. The
     * form still loads the hidden field and submits the null it holds, which
     * the server reads as no change (AlertMonitorEditGuard.test.ts), so the
     * rest of the card still saves.
     */
    test("for an automatic alert with no monitor, the field is left out, and saving keeps it without one", async () => {
      await renderEditForm({ isCreatedAutomatically: true, hasMonitor: false });

      expect(formLoadSelect!["monitor"]).toBeTruthy();
      expect(screen.queryByText("Monitor")).toBeNull();
      expect(screen.queryByPlaceholderText("Select Monitor")).toBeNull();
      expect(screen.queryByText(/raised by this monitor/)).toBeNull();
      expect(screen.queryByRole("button", { name: "Clear selection" })).toBe(
        null,
      );

      act(() => {
        latestProps<{ onChange: (payload: unknown) => void }>(
          "AffectedResourcesPicker",
        ).onChange([OTHER_HOST_ID]);
      });

      const saved: Alert = await save();
      const body: JSONObject = requestBodyOf(saved);

      expect(saved.monitor).toBeNull();
      expect(body["monitor"]).toBeNull();
      expect(
        (saved.hosts || []).map((host: BaseModel): string => {
          return String(host._id);
        }),
      ).toEqual([OTHER_HOST_ID]);
    });

    test("for a manual alert with no monitor, the dropdown is offered", async () => {
      await renderEditForm({
        isCreatedAutomatically: false,
        hasMonitor: false,
      });

      expect(screen.getByText("Monitor")).toBeInTheDocument();
      expect(screen.getByPlaceholderText("Select Monitor")).not.toBeDisabled();
    });
  });
});

/*
 * #12429: the Telemetry & AI and Runbooks tabs. The page keeps every tab's
 * panel mounted, so the AI investigation on Telemetry & AI keeps the
 * header's status live while the reader is on the overview. That mounted
 * the rest of the hidden tabs too, on every open of an incident or an
 * alert: the monitor's telemetry and summary, an alert's data lineage and
 * the runbooks list, each reading what it shows for tabs most responders
 * never open. They mount when their tab is first opened, and stay.
 */
describe.each([
  ["incident", INCIDENT_CASE],
  ["alert", ALERT_CASE],
])(
  "the %s overview's Telemetry & AI and Runbooks tabs",
  (_name: string, pageCase: PageCase) => {
    const dataAlertReads: () => number = (): number => {
      return getListMock.mock.calls.filter((call: Array<unknown>): boolean => {
        return (call[0] as { modelType: unknown }).modelType === DataAlert;
      }).length;
    };

    test("opening the page mounts the header's own read of the AI status, and nothing else of the hidden tabs - not the AI card", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();

      await waitForPage();
      await flush();

      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      // Mounted, and hidden with its tab.
      expect(
        screen.getByTestId("stub-InvestigationHeaderReader"),
      ).not.toBeVisible();
      expect(headerReader().subjectType).toBe(pageCase.noun);
      // The AI card, with its events, report and evidence, waits (#12512).
      expect(mountCounts["InvestigationPanel"]).toBeUndefined();
      expect(screen.queryByTestId("stub-InvestigationPanel")).toBeNull();
      expect(mountCounts["MonitorSummary"]).toBeUndefined();
      expect(mountCounts["Runbooks"]).toBeUndefined();
      expect(screen.queryByTestId("stub-MonitorSummary")).toBeNull();
      expect(screen.queryByTestId("stub-Runbooks")).toBeNull();
      // An alert's data lineage reads its data alerts only on its tab.
      expect(dataAlertReads()).toBe(0);
    });

    test("each tab's cards mount when it is first opened, and stay mounted, without reading again, as the reader moves between tabs", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });

      pageCase.renderPage();

      await waitForPage();

      fireEvent.click(screen.getByRole("tab", { name: "Telemetry & AI" }));
      await flush();

      // The AI card first, then what the monitor read.
      expect(screen.getByTestId("stub-InvestigationPanel")).toBeVisible();
      expect(
        screen
          .getByTestId("stub-InvestigationPanel")
          .compareDocumentPosition(screen.getByTestId("stub-MonitorSummary")) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      expect(mountCounts["InvestigationPanel"]).toBe(1);
      expect(screen.getByTestId("stub-MonitorSummary")).toBeVisible();
      expect(mountCounts["MonitorSummary"]).toBe(1);
      expect(mountCounts["Runbooks"]).toBeUndefined();

      const lineageReads: number = dataAlertReads();
      expect(lineageReads).toBe(pageCase.noun === "alert" ? 2 : 0);

      fireEvent.click(screen.getByRole("tab", { name: "Runbooks" }));
      await flush();

      expect(screen.getByTestId("stub-Runbooks")).toBeVisible();
      expect(mountCounts["Runbooks"]).toBe(1);

      for (const tabName of [
        "Overview & Timeline",
        "Telemetry & AI",
        "Runbooks",
        "Telemetry & AI",
      ]) {
        fireEvent.click(screen.getByRole("tab", { name: tabName }));
        await flush();
      }

      expect(screen.getByTestId("stub-MonitorSummary")).toBeVisible();
      expect(screen.getByTestId("stub-Runbooks")).not.toBeVisible();
      expect(mountCounts["MonitorSummary"]).toBe(1);
      expect(mountCounts["Runbooks"]).toBe(1);
      expect(mountCounts["InvestigationPanel"]).toBe(1);
      expect(mountCounts["InvestigationHeaderReader"]).toBe(1);
      expect(dataAlertReads()).toBe(lineageReads);
    });

    test("a page opened on Telemetry & AI draws the AI card at once", async () => {
      serve(pageCase, { timeline: REOPENED_TIMELINE });
      // A link straight to the tab, or a refresh on it.
      window.history.replaceState(null, "", "/?tab=telemetry-ai");

      try {
        pageCase.renderPage();

        await waitForPage();

        /*
         * The tabs pick the address's tab in an effect, and the card counts
         * its mount in one: wait for both, as waitForPage does.
         */
        expect(
          await screen.findByTestId("stub-InvestigationPanel"),
        ).toBeVisible();
        await waitFor(() => {
          expect(mountCounts["InvestigationPanel"]).toBe(1);
        });
        expect(aiCard().subjectType).toBe(pageCase.noun);
      } finally {
        window.history.replaceState(null, "", "/");
      }
    });
  },
);
