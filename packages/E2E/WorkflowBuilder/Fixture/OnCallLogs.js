/*
 * The Dashboard's on-call logs with a direct page in them - people paged by
 * a workflow's Page Users, Page a Team or Page Whoever Is On Call step, with
 * no on-call policy behind the page.
 *
 * ?page=on-call-logs      On-Call Duty > Execution Logs: the REAL table
 *                         (ExecutionLogsTable), listing two policies' runs
 *                         - one of a policy with a very long name - and
 *                         four direct pages: one started by a workflow with
 *                         a very long name, one by a person, one that paged
 *                         nobody, and one with nothing else known. One run
 *                         is about an incident with a very long title.
 *                         &rows=workflows lists only the pages a workflow
 *                         started: no row is left that holds the name
 *                         column open. &width=1280 gives the card the width
 *                         it has beside the side menu in a window of 1280px
 * ?page=on-call-timeline  one run's timeline: the REAL table
 *                         (ExecutionLogsTimelineTable) of a direct page -
 *                         two people paged, a schedule with nobody on call,
 *                         and a team with no members
 *                         &run=next-in-rotation is a policy's run instead:
 *                         Level 1 pages whoever is on call in Primary, Level
 *                         2 the next person in its rotation, and nobody is
 *                         next in the Secondary rotation
 *                         &run=empty-levels is a policy's run that passed
 *                         two levels at once: Level 1 has no responders,
 *                         nobody was on call in Level 2's schedule, and
 *                         Level 3 paged Alex, all in the same minute
 *                         &run=escalated-past is a policy's run that Jane
 *                         escalated from Level 1 to Level 3, picked in the
 *                         Escalate dialog: Level 2, Platform leads, got the
 *                         line a level skipped that way gets, and Level 3
 *                         paged Alex
 *                         &run=held-messages is a policy's run in an alert
 *                         storm: Alex's SMS is held for a summary, Sam's
 *                         call was told of by one, and Jane's SMS went out
 * ?page=on-call-run       one run's own page (RunView): what triggered it,
 *                         which policy ran and how it stands, over its
 *                         timeline - of an incident with a very long title
 *                         and a policy with a very long name (#16336)
 *                         &run=deleted is a run whose incident and policy
 *                         were deleted since: it keeps their ids alone
 *                         &run=named-rules is a run whose escalation rules
 *                         have names of their own, longer than "Level 1",
 *                         with the statuses that take the most room
 *
 * Nothing of the tables is faked: the columns, the cells' wrapping, the
 * phone layout and the card are the Dashboard's own. Only the API is stood
 * in for (installOnCallLogs): it answers each list with the rows below, a
 * run's own page with the run, and notes what it was asked for in
 * window.__listRequests.
 *
 * The page gives the table the width its card has in the Dashboard on a
 * laptop - beside the side menu, inside the page's gutters - because how
 * much room the columns have is what the specs are about.
 */
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import Email from "Common/Types/Email";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "Common/Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE,
  ON_CALL_LEVEL_PAGED_NOBODY_TIMELINE_MESSAGE,
} from "Common/Types/OnCallDutyPolicy/OnCallEmptyLevel";
import {
  getOnCallHeldLine,
  OnCallHeldOutcome,
} from "Common/Types/OnCallDutyPolicy/OnCallHeldLine";
import {
  ON_CALL_LEVEL_SKIPPED_BY_ESCALATION_TIMELINE_MESSAGE,
  ON_CALL_PAGE_PASSED_ON_STATUS_MESSAGE,
} from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import { getOnCallPolicyRunRecordHandledMessage } from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyRunEnding";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import Permission from "Common/Types/Permission";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import React from "react";
import {
  BrowserRouter,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import ExecutionLogsTable from "../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTable";
import ExecutionLogTimelineTable from "../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTimelineTable";
import RunView from "../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/RunView";

export const ON_CALL_LOGS_PROJECT_ID = "22222222-2222-4222-8222-222222222222";
export const PAGING_WORKFLOW_ID = "44444444-4444-4444-8444-444444444444";
export const DIRECT_PAGE_RUN_ID = "0193c0de-1111-4aaa-8bbb-000000000001";

// The policy whose run escalated to the next person in a rotation.
const NEXT_IN_ROTATION_POLICY_ID = "dddddddd-0000-4000-8000-000000000009";

// A name nobody would call short: it has to wrap, and not widen the table.
export const LONG_WORKFLOW_NAME =
  "Page whoever is on call for critical incidents in the payments platform (EU and US regions)";

// A policy can be named at as much length, and has no label to wrap it.
export const LONG_POLICY_NAME =
  "Payments platform critical escalation for the EU and US regions (primary on call, then secondary, then engineering managers)";

// And a schedule: its team, its rotation, and which of them it is.
export const LONG_SCHEDULE_NAME =
  "TT - System - Infrastructure Team Alpha - Primary";

// An escalation rule, named for who it pages.
export const LONG_RULE_NAME = "Payments platform on-call engineers";

// A title as long as people write them: it wraps, in a column of its own.
export const LONG_INCIDENT_TITLE =
  "Card payments fail at checkout for customers in the EU region after the 14:00 deploy";

const NOW = Date.parse("2026-10-13T16:20:00Z");

function person(id, name, email) {
  const user = new User();
  user._id = id;
  user.name = new Name(name);
  user.email = new Email(email);
  return user;
}

const JANE = person(
  "10000000-0000-4000-8000-000000000001",
  "Jane Doe",
  "jane@example.com",
);
const ALEX = person(
  "10000000-0000-4000-8000-000000000003",
  "Alex Kim",
  "alex@example.com",
);
const SAM = person(
  "10000000-0000-4000-8000-000000000004",
  "Sam Lee",
  "sam@example.com",
);

function policy(name, number) {
  const model = new OnCallDutyPolicy();
  model._id = `dddddddd-0000-4000-8000-00000000000${number}`;
  model.name = name;
  return model;
}

function incident(title, number) {
  const model = new Incident();
  model._id = `1c1d0000-0000-4000-8000-00000000000${number}`;
  model.title = title;
  return model;
}

function alert(title, number) {
  const model = new Alert();
  model._id = `a1e70000-0000-4000-8000-00000000000${number}`;
  model.title = title;
  return model;
}

function run(data) {
  const model = new OnCallDutyPolicyExecutionLog();
  model._id = data.id;
  model.projectId = new ObjectID(ON_CALL_LOGS_PROJECT_ID);

  if (data.policy) {
    model.onCallDutyPolicy = data.policy;
    model.onCallDutyPolicyId = new ObjectID(data.policy._id);
  }

  if (data.workflowName) {
    model.triggeredByWorkflowName = data.workflowName;
    model.triggeredByWorkflowId = new ObjectID(PAGING_WORKFLOW_ID);
  }

  if (data.startedBy) {
    model.triggeredByUser = data.startedBy;
  }

  if (data.incident) {
    model.triggeredByIncident = data.incident;
  }

  if (data.alert) {
    model.triggeredByAlert = data.alert;
  }

  model.status = data.status;
  model.statusMessage = data.statusMessage;
  model.createdAt = new Date(NOW - data.minutesAgo * 60000);

  if (data.acknowledgedBy) {
    model.acknowledgedByUser = data.acknowledgedBy;
  }

  return model;
}

const RUNS = [
  run({
    id: DIRECT_PAGE_RUN_ID,
    workflowName: "Page the on-call engineer",
    incident: incident("Checkout is down", 8),
    status: OnCallDutyPolicyStatus.Executing,
    statusMessage: "2 people were paged.",
    minutesAgo: 3,
  }),
  run({
    id: "0193c0de-2222-4aaa-8bbb-000000000002",
    policy: policy("Critical", 1),
    incident: incident(LONG_INCIDENT_TITLE, 9),
    status: OnCallDutyPolicyStatus.Completed,
    statusMessage: "Execution completed.",
    minutesAgo: 4,
    acknowledgedBy: JANE,
  }),
  run({
    id: "0193c0de-3333-4aaa-8bbb-000000000003",
    workflowName: LONG_WORKFLOW_NAME,
    alert: alert("Database CPU is above 90%", 2),
    status: OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    statusMessage: "Nobody was paged.",
    minutesAgo: 58,
  }),
  run({
    id: "0193c0de-4444-4aaa-8bbb-000000000004",
    startedBy: ALEX,
    alert: alert("Disk is full", 1),
    status: OnCallDutyPolicyStatus.Completed,
    statusMessage: "1 person was paged.",
    minutesAgo: 190,
    acknowledgedBy: JANE,
  }),
  run({
    id: "0193c0de-5555-4aaa-8bbb-000000000005",
    alert: alert("Queue depth is growing", 3),
    status: OnCallDutyPolicyStatus.Error,
    statusMessage: "Paging timed out.",
    minutesAgo: 1500,
  }),
  run({
    id: "0193c0de-6666-4aaa-8bbb-000000000006",
    policy: policy(LONG_POLICY_NAME, 2),
    incident: incident("Checkout is down", 8),
    status: OnCallDutyPolicyStatus.Completed,
    statusMessage: "Execution completed.",
    minutesAgo: 2900,
    acknowledgedBy: ALEX,
  }),
];

/*
 * The run whose own page is drawn: its incident has a number, as a project's
 * incidents do, and it ended when somebody acknowledged it.
 */
function shownRun() {
  const shown = run({
    id: "0193c0de-7777-4aaa-8bbb-000000000007",
    policy: policy(LONG_POLICY_NAME, 2),
    incident: incident(LONG_INCIDENT_TITLE, 9),
    status: OnCallDutyPolicyStatus.Completed,
    statusMessage: getOnCallPolicyRunRecordHandledMessage("incident"),
    minutesAgo: 4,
    acknowledgedBy: JANE,
  });

  shown.triggeredByIncident.incidentNumber = 42;
  shown.triggeredByIncident.incidentNumberWithPrefix = "INC-42";
  shown.triggeredByIncidentId = new ObjectID(shown.triggeredByIncident._id);

  if (new URLSearchParams(window.location.search).get("run") === "deleted") {
    delete shown.triggeredByIncident;
    delete shown.onCallDutyPolicy;
  }

  return shown;
}

// The twelve characters an id ends with, of a line's short one.
function lastPartOfId(id) {
  return String(id).padStart(12, "0");
}

function step(data) {
  const model = new OnCallDutyPolicyExecutionLogTimeline();
  model._id = `71e10000-0000-4000-8000-${lastPartOfId(data.id)}`;
  model.projectId = new ObjectID(ON_CALL_LOGS_PROJECT_ID);

  if (data.user) {
    model.alertSentToUser = data.user;
  }

  if (data.scheduleName) {
    const schedule = new OnCallDutyPolicySchedule();
    schedule._id = "5c4e0000-0000-4000-8000-000000000001";
    schedule.name = data.scheduleName;
    model.onCallDutySchedule = schedule;
    model.onCallDutyScheduleId = new ObjectID(schedule._id);
  }

  // An escalation rule of a policy's run, by name.
  if (data.ruleName) {
    const rule = new OnCallDutyPolicyEscalationRule();
    rule._id = `e5ca0000-0000-4000-8000-${lastPartOfId(data.id)}`;
    rule.name = data.ruleName;
    rule.onCallDutyPolicyId = new ObjectID(NEXT_IN_ROTATION_POLICY_ID);
    model.onCallDutyPolicyEscalationRule = rule;
    model.onCallDutyPolicyId = new ObjectID(NEXT_IN_ROTATION_POLICY_ID);
  }

  // How the page reached them.
  if (data.channels) {
    model.notificationChannels = data.channels;
  }

  // Paged as the next person in the schedule's rotation, or nobody was next.
  if (data.isNextInRotation) {
    model.isNextInRotation = true;
  }

  if (data.teamName) {
    const team = new Team();
    team._id = "7eae0000-0000-4000-8000-000000000009";
    team.name = data.teamName;
    model.userBelongsToTeam = team;
    model.userBelongsToTeamId = new ObjectID(team._id);
  }

  model.status = data.status;
  model.statusMessage = data.statusMessage;
  model.createdAt = new Date(NOW - 3 * 60000);

  if (data.acknowledged) {
    model.acknowledgedAt = new Date(NOW - 60000);
  }

  return model;
}

// A direct page's timeline: no line of it names a policy or a rule.
const TIMELINE = [
  step({
    id: 1,
    user: JANE,
    teamName: "Platform",
    status: OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    statusMessage: "Successfully acknowledged.",
    acknowledged: true,
  }),
  step({
    id: 2,
    user: ALEX,
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by SMS and email.",
  }),
  step({
    id: 3,
    scheduleName: "Secondary",
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage:
      "Skipped because no active users are found in this schedule.",
  }),
  step({
    id: 4,
    teamName: "Night Shift",
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage: "Skipped because this team has no members.",
  }),
];

/*
 * A policy's run that escalated to the next person in a rotation: Level 1
 * paged whoever was on call in Primary, Level 2 the person after them in
 * Primary's rotation - and nobody was next in Secondary's.
 */
const NEXT_IN_ROTATION_TIMELINE = [
  step({
    id: 5,
    ruleName: "Level 1",
    user: ALEX,
    scheduleName: "Primary",
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by SMS and email.",
  }),
  step({
    id: 6,
    ruleName: "Level 2",
    user: SAM,
    scheduleName: "Primary",
    isNextInRotation: true,
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by SMS and email.",
  }),
  step({
    id: 7,
    ruleName: "Level 2",
    scheduleName: "Secondary",
    isNextInRotation: true,
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage:
      "Skipped because nobody is next in this schedule's rotation: it has nobody else in it, or everybody else in it is away.",
  }),
];

/*
 * A policy's run that passed two levels at once, as a level with nobody to
 * page is (Common/Types/OnCallDutyPolicy/OnCallEmptyLevel): Level 1 has no
 * responders; nobody was on call in Level 2's schedule, so Level 2 could
 * page nobody either; Level 3 paged Alex - all in the same minute. Each
 * empty level writes a line of its own, in the engine's own words.
 */
const EMPTY_LEVELS_TIMELINE = [
  step({
    id: 8,
    ruleName: "Level 1",
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage: ON_CALL_LEVEL_HAS_NO_RESPONDERS_TIMELINE_MESSAGE,
  }),
  step({
    id: 9,
    ruleName: "Level 2",
    scheduleName: "Secondary",
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage:
      "Skipped because no active users are found in this schedule.",
  }),
  step({
    id: "a",
    ruleName: "Level 2",
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage: ON_CALL_LEVEL_PAGED_NOBODY_TIMELINE_MESSAGE,
  }),
  step({
    id: "b",
    ruleName: "Level 3",
    user: ALEX,
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by SMS and email.",
  }),
];

/*
 * A policy's run that the person paged escalated to a later level than the
 * next, picked in the Escalate dialog (Common's OnCallPagePassOn level
 * choice): Jane escalated at Level 1 and picked Level 3, so Level 2,
 * Platform leads, was skipped - its line names nobody and says the page was
 * escalated past it - and Level 3 paged Alex, all in the same minute.
 */
const ESCALATED_PAST_TIMELINE = [
  step({
    id: "c",
    ruleName: "First responders",
    user: JANE,
    status: OnCallDutyExecutionLogTimelineStatus.PassedOn,
    statusMessage: ON_CALL_PAGE_PASSED_ON_STATUS_MESSAGE,
  }),
  step({
    id: "d",
    ruleName: "Platform leads",
    status: OnCallDutyExecutionLogTimelineStatus.Skipped,
    statusMessage: ON_CALL_LEVEL_SKIPPED_BY_ESCALATION_TIMELINE_MESSAGE,
  }),
  step({
    id: "e",
    ruleName: "DBA leads",
    user: ALEX,
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by SMS and email.",
  }),
];

/*
 * The timeline of the run drawn as a page (?page=on-call-run): Level 1 paged
 * two people through a schedule with a long name, and Jane acknowledged.
 */
const SHOWN_RUN_TIMELINE = [
  step({
    id: "f",
    ruleName: "Level 1",
    user: JANE,
    scheduleName: LONG_SCHEDULE_NAME,
    channels: [OnCallPageChannel.Push, OnCallPageChannel.SMS],
    status: OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    statusMessage: "Successfully acknowledged.",
    acknowledged: true,
  }),
  step({
    id: "0",
    ruleName: "Level 1",
    user: ALEX,
    scheduleName: LONG_SCHEDULE_NAME,
    channels: [OnCallPageChannel.Email],
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by email.",
  }),
];

/*
 * A run whose escalation rules are named for who they page, as most are, with
 * the statuses that take the most room (?page=on-call-run&run=named-rules).
 */
const NAMED_RULES_TIMELINE = [
  step({
    id: 20,
    ruleName: LONG_RULE_NAME,
    user: ALEX,
    scheduleName: LONG_SCHEDULE_NAME,
    channels: [OnCallPageChannel.Push, OnCallPageChannel.SMS],
    status: OnCallDutyExecutionLogTimelineStatus.PassedOn,
    statusMessage: ON_CALL_PAGE_PASSED_ON_STATUS_MESSAGE,
  }),
  step({
    id: 21,
    ruleName: "Engineering managers",
    user: SAM,
    channels: [OnCallPageChannel.Email],
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by email.",
  }),
  step({
    id: 22,
    ruleName: "Engineering managers",
    user: JANE,
    channels: [OnCallPageChannel.Email, OnCallPageChannel.Call],
    status: OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
    statusMessage: "Successfully acknowledged.",
    acknowledged: true,
  }),
];

/*
 * A policy's run in an alert storm, in a project that limits how many SMS
 * messages and calls one person gets (OnCallHeldLine): Alex had reached the
 * limit, so their SMS waits for the summary; Sam's call was held too, and
 * the summary told them of it; Jane was under the limit.
 */
const HELD_MESSAGES_TIMELINE = [
  step({
    id: 10,
    ruleName: "Level 1",
    user: ALEX,
    channels: [OnCallPageChannel.Push, OnCallPageChannel.Email],
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: getOnCallHeldLine({
      channel: OnCallPageChannel.SMS,
      limit: 10,
      minutes: 5,
      outcome: OnCallHeldOutcome.Waiting,
      at: new Date(NOW + 2 * 60000),
    }),
  }),
  step({
    id: 11,
    ruleName: "Level 1",
    user: SAM,
    channels: [OnCallPageChannel.Email, OnCallPageChannel.Call],
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: getOnCallHeldLine({
      channel: OnCallPageChannel.Call,
      limit: 5,
      minutes: 5,
      outcome: OnCallHeldOutcome.SentInSummary,
      at: new Date(NOW),
      pages: 12,
    }),
  }),
  step({
    id: 12,
    ruleName: "Level 1",
    user: JANE,
    channels: [OnCallPageChannel.Email, OnCallPageChannel.SMS],
    status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    statusMessage: "Notification sent by email and SMS.",
  }),
];

/*
 * The run the timeline is of: a direct page, &run=next-in-rotation,
 * &run=empty-levels, &run=escalated-past or &run=held-messages - or, on a
 * run's own page, the run it is about.
 */
function shownTimeline() {
  const params = new URLSearchParams(window.location.search);
  const shown = params.get("run");

  if (params.get("page") === "on-call-run") {
    return shown === "named-rules" ? NAMED_RULES_TIMELINE : SHOWN_RUN_TIMELINE;
  }

  if (shown === "next-in-rotation") {
    return NEXT_IN_ROTATION_TIMELINE;
  }

  if (shown === "empty-levels") {
    return EMPTY_LEVELS_TIMELINE;
  }

  if (shown === "escalated-past") {
    return ESCALATED_PAST_TIMELINE;
  }

  if (shown === "held-messages") {
    return HELD_MESSAGES_TIMELINE;
  }

  return TIMELINE;
}

function result(rows, data) {
  return { data: rows, count: rows.length, skip: 0, limit: data.limit };
}

/*
 * The runs the list shows. With &rows=workflows, only the pages a workflow
 * started: every row is then a label with a name under it, and nothing
 * wider - a person, a policy's long name - holds the column open.
 */
function shownRuns() {
  const rows = new URLSearchParams(window.location.search).get("rows");

  if (rows === "workflows") {
    return RUNS.filter((shown) => {
      return Boolean(shown.triggeredByWorkflowName);
    });
  }

  return RUNS;
}

/*
 * Stands in for the API and for who is signed in: somebody who may read
 * everything in the project.
 */
export function installOnCallLogs() {
  const held = Object.values(Permission);

  window.__listRequests = [];

  ProjectUtil.getCurrentProjectId = () => {
    return new ObjectID(ON_CALL_LOGS_PROJECT_ID);
  };

  PermissionUtil.getAllPermissions = () => {
    return held;
  };

  PermissionUtil.getProjectPermissions = () => {
    return {
      _type: "UserTenantAccessPermission",
      projectId: new ObjectID(ON_CALL_LOGS_PROJECT_ID),
      permissions: held.map((permission) => {
        return {
          _type: "UserPermission",
          permission: permission,
          labelIds: [],
          isBlockPermission: false,
        };
      }),
    };
  };

  PermissionUtil.getGlobalPermissions = () => {
    return {
      _type: "UserGlobalAccessPermission",
      projectIds: [new ObjectID(ON_CALL_LOGS_PROJECT_ID)],
      globalPermissions: [
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
      ],
    };
  };

  UserUtil.getUserId = () => {
    return new ObjectID(JANE._id);
  };

  UserUtil.isMasterAdmin = () => {
    return false;
  };

  ModelAPI.getList = async (data) => {
    window.__listRequests.push({
      model: new data.modelType().tableName,
      select: Object.keys(data.select || {}),
    });

    if (data.modelType === OnCallDutyPolicyExecutionLog) {
      return result(shownRuns(), data);
    }

    if (data.modelType === OnCallDutyPolicyExecutionLogTimeline) {
      return result(shownTimeline(), data);
    }

    return result([], data);
  };

  ModelAPI.getItem = async () => {
    return shownRun();
  };

  ModelAPI.count = async () => {
    return 0;
  };
}

// What App.tsx does for every page: the router's hooks, handed to Navigation.
function Shell(props) {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());

  return props.children;
}

/*
 * The width the table's card has in the Dashboard on a laptop: the page is
 * 80rem wide at most, with its gutters, and the side menu takes its share.
 * On a phone the card is as wide as the screen allows.
 */
const CARD_WIDTH = "55rem";

/*
 * And in a window of 1280px, beside On-Call's side menu: a page's cards are
 * 940px wide, in the frame's 16px on either side.
 */
const WIDTH_AT_1280PX = "972px";

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
function Frame(props) {
  return (
    <BrowserRouter useTransitions={false}>
      <Shell>
        <div
          data-testid="on-call-logs-page"
          style={{ padding: "16px", maxWidth: props.width || CARD_WIDTH }}
        >
          {props.children}
        </div>
      </Shell>
    </BrowserRouter>
  );
}

export function OnCallLogsPage() {
  const isAt1280px =
    new URLSearchParams(window.location.search).get("width") === "1280";

  return (
    <Frame width={isAt1280px ? WIDTH_AT_1280PX : undefined}>
      <ExecutionLogsTable />
    </Frame>
  );
}

export function OnCallTimelinePage() {
  return (
    <Frame>
      <ExecutionLogTimelineTable
        onCallPolicyExecutionLogId={new ObjectID(DIRECT_PAGE_RUN_ID)}
      />
    </Frame>
  );
}

export function OnCallRunPage() {
  return (
    <Frame width={WIDTH_AT_1280PX}>
      <RunView executionLogId={new ObjectID(DIRECT_PAGE_RUN_ID)} />
    </Frame>
  );
}
