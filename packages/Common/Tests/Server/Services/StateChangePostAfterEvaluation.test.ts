/*
 * What an incident's or alert's state change posts - the "Changed State to
 * Resolved" feed entry with its Slack/Teams/Mattermost post, and for the
 * last state the message its channels get before they are archived - no
 * longer runs while a monitor's result is evaluated, holding the monitor's
 * lock (#12321).
 *
 * A state change made in an evaluation (MonitorStatusChangeFollowUp.
 * runInEvaluation, which MonitorResource.monitorResource runs every result
 * in - MonitorIncident.resolveOpenIncident and MonitorAlert.resolveOpenAlert
 * among it) waits in its record's line (RecordStateChangeFollowUp), and the
 * state timeline's create returns without waiting for Slack: here a
 * workspace sender that does not answer until the test lets it. The
 * record's follow-up job (postWaitingStateChange) then posts it, then
 * archives the channels.
 *
 * Driven through the real onCreateSuccess hooks and the real feed services;
 * below them everything is stubbed: the reads and writes around the change,
 * the feed's INSERT and the workspace sender. Valkey is an in-memory
 * stand-in (FakeFollowUpLineRedis) and the queue a spy.
 */

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import AlertMeasurementValueService from "../../../Server/Services/AlertMeasurementValueService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import IncidentAlertService from "../../../Server/Services/IncidentAlertService";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentMeasurementValueService from "../../../Server/Services/IncidentMeasurementValueService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import IncidentStateTimelineService from "../../../Server/Services/IncidentStateTimelineService";
import ProjectMilestoneService from "../../../Server/Services/ProjectMilestoneService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import AIIncidentPostmortemRunner from "../../../Server/Utils/AI/SRE/IncidentPostmortemRunner";
import InvestigationGrader from "../../../Server/Utils/AI/SRE/InvestigationGrader";
import FormFollowUp from "../../../Server/Utils/Form/FormFollowUp";
import MonitorStatusChangeFollowUp from "../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import OnCallAcknowledgementTimeout from "../../../Server/Utils/OnCall/OnCallAcknowledgementTimeout";
import RecordCreatedFollowUp, {
  CreatedRecordType,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordStateChangeFollowUp, {
  RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
  WaitingStateChangesPosted,
} from "../../../Server/Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import StateChangeLock from "../../../Server/Utils/StateChangeLock";
import StateChangeNote from "../../../Server/Utils/StateChangeNote";
import WorkspaceRecordAnnouncementCard from "../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import AlertFeed from "../../../Models/DatabaseModels/AlertFeed";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentFeed from "../../../Models/DatabaseModels/IncidentFeed";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import URL from "../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import FakeFollowUpLineRedis from "../TestingUtils/Redis/FakeFollowUpLineRedis";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ALERT_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");
const USER_ID: ObjectID = new ObjectID("88888888-8888-4888-8888-888888888888");

const INCIDENT_LINE_KEY: string = `record-state-change-follow-up:line:Incident:${INCIDENT_ID.toString()}`;
const ALERT_LINE_KEY: string = `record-state-change-follow-up:line:Alert:${ALERT_ID.toString()}`;

// The probe path's props: root, no user.
const EVALUATION: DatabaseCommonInteractionProps = { isRoot: true };
const PERSON: DatabaseCommonInteractionProps = {
  userId: USER_ID,
  tenantId: PROJECT_ID,
};

function incidentStateRow(order: number): IncidentState {
  const state: IncidentState = new IncidentState(ObjectID.generate());
  state.order = order;
  state.isCreatedState = order === 1;
  state.isAcknowledgedState = order === 2;
  state.isResolvedState = order === 3;
  state.name = ["Created", "Acknowledged", "Resolved"][order - 1] || "";
  return state;
}

const INCIDENT_STATES: Array<IncidentState> = [
  incidentStateRow(1),
  incidentStateRow(2),
  incidentStateRow(3),
];
const INCIDENT_CREATED: IncidentState = INCIDENT_STATES[0]!;
const INCIDENT_ACKNOWLEDGED: IncidentState = INCIDENT_STATES[1]!;
const INCIDENT_RESOLVED: IncidentState = INCIDENT_STATES[2]!;

const ALERT_ACKNOWLEDGED_ID: ObjectID = ObjectID.generate();
const ALERT_RESOLVED_ID: ObjectID = ObjectID.generate();

type Hook = (...args: Array<unknown>) => Promise<unknown>;

function hookOf(service: unknown, name: string): Hook {
  return ((service as Record<string, Hook>)[name] as Hook).bind(service);
}

let valkey: FakeFollowUpLineRedis;
let isConnected: boolean;
let addJob: jest.SpyInstance;
let feedRows: Array<IncidentFeed | AlertFeed>;
let isLastState: boolean;

// What reached Slack/Teams, in order: "post:<markdown>", "archive:<message>".
let events: Array<string>;

// The workspace sender answers once the test opens this gate.
let openWorkspaceSender: () => void;
let workspaceSenderGate: Promise<void>;

// Settles to "settled", or to "pending" when `promise` is still waiting after `ms`.
async function settlesWithin(
  promise: Promise<unknown>,
  ms: number,
): Promise<"settled" | "pending"> {
  let timer: ReturnType<typeof setTimeout> | undefined;

  const result: "settled" | "pending" = await Promise.race([
    promise.then((): "settled" => {
      return "settled";
    }),
    new Promise<"pending">((resolve: (value: "pending") => void) => {
      timer = setTimeout(() => {
        resolve("pending");
      }, ms);
    }),
  ]);

  clearTimeout(timer);

  return result;
}

// Lets the background work a hook started - an archive - run.
async function turns(): Promise<void> {
  for (let i: number = 0; i < 20; i++) {
    await Promise.resolve();
  }
}

function standInIncidentHook(): void {
  jest
    .spyOn(IncidentStateTimelineService, "updateOneById")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(IncidentService, "updateOneBy")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(IncidentStateService, "findOneBy")
    .mockImplementation((async (findBy: {
      query: { _id?: unknown };
    }): Promise<IncidentState | null> => {
      return (
        INCIDENT_STATES.find((state: IncidentState) => {
          return state.id!.toString() === String(findBy.query._id);
        }) || null
      );
    }) as never);
  jest
    .spyOn(IncidentStateService, "getAllIncidentStates")
    .mockResolvedValue(INCIDENT_STATES);
  jest
    .spyOn(IncidentAlertService, "cascadeIncidentStateToLinkedAlerts")
    .mockResolvedValue(undefined as never);
  jest.spyOn(IncidentService, "getIncidentNumber").mockResolvedValue({
    number: 42,
    numberWithPrefix: "INC-42",
  });
  jest
    .spyOn(IncidentService, "getIncidentLinkInDashboard")
    .mockResolvedValue(URL.fromString("https://oneuptime.example/incident"));
  jest
    .spyOn(
      IncidentStateTimelineService as unknown as {
        autoAssignIncidentCommander: () => Promise<void>;
      },
      "autoAssignIncidentCommander",
    )
    .mockResolvedValue(undefined);
  jest.spyOn(IncidentService, "findOneBy").mockResolvedValue({
    projectId: PROJECT_ID,
    monitors: [],
    holdsMonitors: false,
  } as unknown as Incident);
  jest
    .spyOn(AIIncidentPostmortemRunner, "draftPostmortemOnResolve")
    .mockResolvedValue(undefined);
  jest
    .spyOn(InvestigationGrader, "gradeInvestigationOnResolve")
    .mockResolvedValue(undefined);
  jest
    .spyOn(IncidentService, "refreshIncidentMetrics")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(IncidentMeasurementValueService, "recomputeForIncident")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(
      IncidentStateTimelineService as unknown as {
        trackSlaStateChange: () => Promise<void>;
      },
      "trackSlaStateChange",
    )
    .mockResolvedValue(undefined);
  jest
    .spyOn(
      IncidentStateTimelineService as unknown as {
        isLastIncidentState: () => Promise<boolean>;
      },
      "isLastIncidentState",
    )
    .mockImplementation(async (): Promise<boolean> => {
      return isLastState;
    });

  // The feed's INSERT.
  jest
    .spyOn(IncidentFeedService, "create")
    .mockImplementation((async (createBy: {
      data: IncidentFeed;
    }): Promise<IncidentFeed> => {
      feedRows.push(createBy.data);
      return createBy.data;
    }) as never);
}

function standInAlertHook(): void {
  jest
    .spyOn(AlertStateTimelineService, "updateOneById")
    .mockResolvedValue(undefined as never);
  jest.spyOn(AlertService, "updateOneBy").mockResolvedValue(undefined as never);
  jest
    .spyOn(AlertStateService, "findOneBy")
    .mockImplementation((async (findBy: {
      query: { _id?: unknown };
    }): Promise<AlertState> => {
      const state: AlertState = new AlertState();
      const isResolved: boolean =
        String(findBy.query._id) === ALERT_RESOLVED_ID.toString();
      state.name = isResolved ? "Resolved" : "Acknowledged";
      return state;
    }) as never);
  jest
    .spyOn(AlertStateService, "isResolvedAlertState")
    .mockImplementation((async (data: {
      alertStateId: ObjectID;
    }): Promise<boolean> => {
      return data.alertStateId.toString() === ALERT_RESOLVED_ID.toString();
    }) as never);
  jest
    .spyOn(AlertStateService, "isAcknowledgedAlertState")
    .mockResolvedValue(true as never);
  jest.spyOn(AlertService, "getAlertNumber").mockResolvedValue({
    number: 7,
    numberWithPrefix: "ALT-7",
  });
  jest
    .spyOn(AlertService, "getAlertLinkInDashboard")
    .mockResolvedValue(URL.fromString("https://oneuptime.example/alert"));
  jest
    .spyOn(InvestigationGrader, "gradeInvestigationOnResolve")
    .mockResolvedValue(undefined);
  jest
    .spyOn(AlertService, "refreshAlertMetrics")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(AlertMeasurementValueService, "recomputeForAlert")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(
      AlertStateTimelineService as unknown as {
        isLastAlertState: () => Promise<boolean>;
      },
      "isLastAlertState",
    )
    .mockImplementation(async (): Promise<boolean> => {
      return isLastState;
    });

  // The feed's INSERT.
  jest.spyOn(AlertFeedService, "create").mockImplementation((async (createBy: {
    data: AlertFeed;
  }): Promise<AlertFeed> => {
    feedRows.push(createBy.data);
    return createBy.data;
  }) as never);
}

// The incident's state moves `from` one `to` another, as its create's onCreateSuccess sees it.
function moveIncident(data: {
  from: IncidentState | null;
  to: IncidentState;
  props: DatabaseCommonInteractionProps;
  startsAt?: Date | undefined;
}): Promise<unknown> {
  const before: IncidentStateTimeline | null = data.from
    ? new IncidentStateTimeline()
    : null;

  if (before && data.from) {
    before._id = ObjectID.generate().toString();
    before.incidentStateId = data.from.id!;
  }

  const created: IncidentStateTimeline = new IncidentStateTimeline();
  created._id = ObjectID.generate().toString();
  created.projectId = PROJECT_ID;
  created.incidentId = INCIDENT_ID;
  created.incidentStateId = data.to.id!;
  created.startsAt = data.startsAt || new Date();
  created.rootCause = "Ping succeeded.";

  return hookOf(IncidentStateTimelineService, "onCreateSuccess")(
    {
      createBy: { data: created, props: data.props },
      carryForward: {
        statusTimelineBeforeThisStatus: before,
        statusTimelineAfterThisStatus: null,
        publicNote: undefined,
        publicNoteToPost: undefined,
        privateNotesToPost: [],
        writtenRootCause: undefined,
        mutex: null,
      },
    },
    created,
  );
}

function moveAlert(data: {
  from: ObjectID;
  to: ObjectID;
  props: DatabaseCommonInteractionProps;
}): Promise<unknown> {
  const before: AlertStateTimeline = new AlertStateTimeline();
  before._id = ObjectID.generate().toString();
  before.alertStateId = data.from;

  const created: AlertStateTimeline = new AlertStateTimeline();
  created._id = ObjectID.generate().toString();
  created.projectId = PROJECT_ID;
  created.alertId = ALERT_ID;
  created.alertStateId = data.to;
  created.startsAt = new Date();

  return hookOf(AlertStateTimelineService, "onCreateSuccess")(
    {
      createBy: { data: created, props: data.props },
      carryForward: {
        statusTimelineBeforeThisStatus: before,
        statusTimelineAfterThisStatus: null,
        privateNotesToPost: [],
        writtenRootCause: undefined,
        mutex: null,
      },
    },
    created,
  );
}

// The incident's follow-up job, as RecordCreatedFollowUpRun runs it.
function runIncidentJob(): Promise<WaitingStateChangesPosted> {
  return RecordStateChangeFollowUp.postWaiting({
    recordType: CreatedRecordType.Incident,
    recordId: INCIDENT_ID,
    isFinalAttempt: false,
    post: (waiting: { projectId: ObjectID; post: JSONObject }) => {
      return IncidentStateTimelineService.postWaitingStateChange({
        incidentId: INCIDENT_ID,
        projectId: waiting.projectId,
        post: waiting.post,
      });
    },
  });
}

function runAlertJob(): Promise<WaitingStateChangesPosted> {
  return RecordStateChangeFollowUp.postWaiting({
    recordType: CreatedRecordType.Alert,
    recordId: ALERT_ID,
    isFinalAttempt: false,
    post: (waiting: { projectId: ObjectID; post: JSONObject }) => {
      return AlertStateTimelineService.postWaitingStateChange({
        alertId: ALERT_ID,
        projectId: waiting.projectId,
        post: waiting.post,
      });
    },
  });
}

beforeEach(() => {
  valkey = new FakeFollowUpLineRedis();
  isConnected = true;
  events = [];
  feedRows = [];
  isLastState = true;

  workspaceSenderGate = new Promise<void>((resolve: () => void) => {
    openWorkspaceSender = resolve;
  });

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });
  jest.spyOn(RecordCreatedFollowUp, "getPriority").mockResolvedValue(3);
  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);

  jest
    .spyOn(StateChangeLock, "giveBackFor")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ProjectMilestoneService, "reachInBackground")
    .mockReturnValue(undefined as never);
  jest
    .spyOn(WorkspaceRecordAnnouncementCard, "refreshInBackground")
    .mockReturnValue(undefined as never);
  jest
    .spyOn(FormFollowUp, "tellOfStateChangeInBackground")
    .mockReturnValue(undefined as never);
  jest
    .spyOn(StateChangeNote, "postPrivateNotes")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(OnCallAcknowledgementTimeout, "onRecordStateChanged")
    .mockResolvedValue(undefined as never);

  // The Slack/Teams post a feed entry makes, and the archive.
  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "sendWorkspaceMarkdownNotification",
    )
    .mockImplementation((async (data: {
      feedInfoInMarkdown: string;
    }): Promise<void> => {
      events.push(`post:${data.feedInfoInMarkdown}`);
      await workspaceSenderGate;
    }) as never);
  jest
    .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
    .mockImplementation((async (data: {
      sendMessageBeforeArchiving: { text: string };
    }): Promise<void> => {
      events.push(`archive:${data.sendMessageBeforeArchiving.text}`);
      await workspaceSenderGate;
    }) as never);
});

afterEach(() => {
  openWorkspaceSender();
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("an incident's state change made while a monitor's result is evaluated", () => {
  beforeEach(() => {
    standInIncidentHook();
  });

  it("REGRESSION: an evaluation's resolve returns without waiting for a slow Slack/Teams sender - nothing is posted or archived while the monitor's lock is held", async () => {
    const startedAt: number = Date.now();

    const resolved: Promise<unknown> =
      MonitorStatusChangeFollowUp.runInEvaluation(() => {
        return moveIncident({
          from: INCIDENT_ACKNOWLEDGED,
          to: INCIDENT_RESOLVED,
          props: EVALUATION,
        });
      });

    // The workspace sender has not answered, and never will in this test.
    expect(await settlesWithin(resolved, 1000)).toBe("settled");
    expect(Date.now() - startedAt).toBeLessThan(1000);
    await turns();

    expect(events).toEqual([]);
    expect(feedRows).toEqual([]);

    // Waiting in the incident's line, and its job queued.
    expect(valkey.members(INCIDENT_LINE_KEY)).toHaveLength(1);
    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob).toHaveBeenCalledWith(
      QueueName.RecordCreatedFollowUp,
      expect.any(String),
      RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
      expect.objectContaining({ incidentId: INCIDENT_ID.toString() }),
      expect.objectContaining({ priority: 3 }),
    );
  });

  it("its follow-up job then posts it as it would have been posted - the entry filed when it was made - and archives the channels only after", async () => {
    const madeAt: number = Date.now();
    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return moveIncident({
        from: INCIDENT_ACKNOWLEDGED,
        to: INCIDENT_RESOLVED,
        props: EVALUATION,
      });
    });
    openWorkspaceSender();

    const result: WaitingStateChangesPosted = await runIncidentJob();

    expect(result.posted).toBe(1);
    expect(events).toEqual([
      expect.stringMatching(
        /^post:.*Changed \*\*\[Incident INC-42\]\(https:\/\/oneuptime\.example\/incident\) State\*\* to \*\*Resolved\*\*$/,
      ),
      "archive:**[Incident INC-42](https://oneuptime.example/incident)** is resolved. Archiving channel.",
    ]);

    expect(feedRows).toHaveLength(1);
    const row: IncidentFeed = feedRows[0] as IncidentFeed;
    expect(row.incidentId?.toString()).toBe(INCIDENT_ID.toString());
    expect(row.moreInformationInMarkdown).toContain("Ping succeeded.");
    expect(row.postedAt!.getTime()).toBeGreaterThanOrEqual(madeAt);
    expect(row.postedAt!.getTime()).toBeLessThanOrEqual(madeAt + 1000);

    expect(
      WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification,
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        notificationFor: { incidentId: INCIDENT_ID },
      }),
    );
    expect(valkey.sortedSets.has(INCIDENT_LINE_KEY)).toBe(false);
  });

  it("several state changes - acknowledged, then resolved - are posted in the order they were made, the archive last", async () => {
    await MonitorStatusChangeFollowUp.runInEvaluation(async () => {
      isLastState = false;
      await moveIncident({
        from: INCIDENT_CREATED,
        to: INCIDENT_ACKNOWLEDGED,
        props: EVALUATION,
        startsAt: new Date(Date.now() - 1000),
      });
      isLastState = true;
      await moveIncident({
        from: INCIDENT_ACKNOWLEDGED,
        to: INCIDENT_RESOLVED,
        props: EVALUATION,
      });
    });
    openWorkspaceSender();

    await runIncidentJob();

    expect(events).toEqual([
      expect.stringContaining("to **Acknowledged**"),
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
  });

  it("one that is not the incident's last state archives nothing", async () => {
    isLastState = false;
    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return moveIncident({
        from: INCIDENT_CREATED,
        to: INCIDENT_ACKNOWLEDGED,
        props: EVALUATION,
      });
    });
    openWorkspaceSender();

    await runIncidentJob();

    expect(events).toEqual([expect.stringContaining("to **Acknowledged**")]);
  });

  it("the incident's first state - announced by its Created message, posted to no channel - is filed where it is made, and nothing waits", async () => {
    isLastState = false;

    const created: Promise<unknown> =
      MonitorStatusChangeFollowUp.runInEvaluation(() => {
        return moveIncident({
          from: null,
          to: INCIDENT_CREATED,
          props: EVALUATION,
        });
      });

    expect(await settlesWithin(created, 1000)).toBe("settled");
    expect(feedRows).toHaveLength(1);
    expect(events).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
    expect(valkey.sortedSets.has(INCIDENT_LINE_KEY)).toBe(false);
  });

  it("is posted before the create returns when Valkey is not connected - never lost for want of a line", async () => {
    isConnected = false;

    const resolved: Promise<unknown> =
      MonitorStatusChangeFollowUp.runInEvaluation(() => {
        return moveIncident({
          from: INCIDENT_ACKNOWLEDGED,
          to: INCIDENT_RESOLVED,
          props: EVALUATION,
        });
      });

    // It waits for the workspace sender, as it always has.
    expect(await settlesWithin(resolved, 100)).toBe("pending");
    openWorkspaceSender();
    await resolved;
    await turns();

    expect(events).toEqual([
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is posted before the create returns when its job cannot be queued, and does not stay in the line", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));
    openWorkspaceSender();

    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return moveIncident({
        from: INCIDENT_ACKNOWLEDGED,
        to: INCIDENT_RESOLVED,
        props: EVALUATION,
      });
    });
    await turns();

    expect(events).toEqual([
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
    expect(feedRows).toHaveLength(1);
    expect(valkey.sortedSets.has(INCIDENT_LINE_KEY)).toBe(false);
  });
});

describe("an incident's state change made anywhere else", () => {
  beforeEach(() => {
    standInIncidentHook();
  });

  it("a person's resolve still posts before it returns, then archives the channels, as before", async () => {
    const resolved: Promise<unknown> = moveIncident({
      from: INCIDENT_ACKNOWLEDGED,
      to: INCIDENT_RESOLVED,
      props: PERSON,
    });

    expect(await settlesWithin(resolved, 100)).toBe("pending");
    expect(events).toEqual([expect.stringContaining("to **Resolved**")]);

    openWorkspaceSender();
    await resolved;
    await turns();

    expect(events).toEqual([
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
    expect(feedRows).toHaveLength(1);
    expect(feedRows[0]!.userId?.toString()).toBe(USER_ID.toString());
    expect(addJob).not.toHaveBeenCalled();
    expect(valkey.calls).toEqual(["exists"]);
  });

  it("made while the incident has state changes waiting, it joins the line behind them, so the incident's messages stay in order", async () => {
    isLastState = false;
    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return moveIncident({
        from: INCIDENT_CREATED,
        to: INCIDENT_ACKNOWLEDGED,
        props: EVALUATION,
        startsAt: new Date(Date.now() - 1000),
      });
    });

    isLastState = true;
    const resolved: Promise<unknown> = moveIncident({
      from: INCIDENT_ACKNOWLEDGED,
      to: INCIDENT_RESOLVED,
      props: PERSON,
    });

    expect(await settlesWithin(resolved, 1000)).toBe("settled");
    expect(events).toEqual([]);
    expect(valkey.members(INCIDENT_LINE_KEY)).toHaveLength(2);

    openWorkspaceSender();
    await runIncidentJob();

    expect(events).toEqual([
      expect.stringContaining("to **Acknowledged**"),
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
    // Still credited to the person who resolved it.
    expect(feedRows[1]!.userId?.toString()).toBe(USER_ID.toString());
  });
});

describe("an alert's state change made while a monitor's result is evaluated", () => {
  beforeEach(() => {
    standInAlertHook();
  });

  it("REGRESSION: an evaluation's resolve returns without waiting for a slow Slack/Teams sender, and its follow-up job posts it, then archives the channels", async () => {
    const startedAt: number = Date.now();

    const resolved: Promise<unknown> =
      MonitorStatusChangeFollowUp.runInEvaluation(() => {
        return moveAlert({
          from: ALERT_ACKNOWLEDGED_ID,
          to: ALERT_RESOLVED_ID,
          props: EVALUATION,
        });
      });

    expect(await settlesWithin(resolved, 1000)).toBe("settled");
    expect(Date.now() - startedAt).toBeLessThan(1000);
    await turns();

    expect(events).toEqual([]);
    expect(feedRows).toEqual([]);
    expect(valkey.members(ALERT_LINE_KEY)).toHaveLength(1);
    expect(addJob).toHaveBeenCalledWith(
      QueueName.RecordCreatedFollowUp,
      expect.any(String),
      RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
      expect.objectContaining({ alertId: ALERT_ID.toString() }),
      expect.anything(),
    );

    openWorkspaceSender();
    await runAlertJob();

    expect(events).toEqual([
      expect.stringMatching(
        /^post:.*Changed \*\*\[Alert ALT-7\]\(https:\/\/oneuptime\.example\/alert\) State\*\* to \*\*Resolved\*\*$/,
      ),
      "archive:**[Alert ALT-7](https://oneuptime.example/alert)** is resolved. Archiving channel.",
    ]);
    expect(feedRows).toHaveLength(1);
    expect((feedRows[0] as AlertFeed).alertId?.toString()).toBe(
      ALERT_ID.toString(),
    );
    expect(valkey.sortedSets.has(ALERT_LINE_KEY)).toBe(false);
  });

  it("a person's resolve still posts before it returns, then archives, as before", async () => {
    const resolved: Promise<unknown> = moveAlert({
      from: ALERT_ACKNOWLEDGED_ID,
      to: ALERT_RESOLVED_ID,
      props: PERSON,
    });

    expect(await settlesWithin(resolved, 100)).toBe("pending");
    openWorkspaceSender();
    await resolved;
    await turns();

    expect(events).toEqual([
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is posted before the create returns when Valkey is not connected", async () => {
    isConnected = false;
    openWorkspaceSender();

    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return moveAlert({
        from: ALERT_ACKNOWLEDGED_ID,
        to: ALERT_RESOLVED_ID,
        props: EVALUATION,
      });
    });
    await turns();

    expect(events).toEqual([
      expect.stringContaining("to **Resolved**"),
      expect.stringContaining("archive:"),
    ]);
    expect(addJob).not.toHaveBeenCalled();
  });
});

describe("a waiting state change that does not say what to post", () => {
  it("is not posted, and its job goes on", async () => {
    standInIncidentHook();
    await IncidentStateTimelineService.postWaitingStateChange({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      post: {},
    });

    expect(feedRows).toEqual([]);
    expect(events).toEqual([]);
  });
});
