import Alert from "../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import Project from "../../../Models/DatabaseModels/Project";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import AlertService from "../../../Server/Services/AlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyEscalationRuleTeamService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleTeamService";
import OnCallDutyPolicyEscalationRuleUserService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleUserService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import UserNotificationRuleService from "../../../Server/Services/UserNotificationRuleService";
import logger from "../../../Server/Utils/Logger";
import SharedReads from "../../../Server/Utils/SharedReads";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import URL from "../../../Types/API/URL";
import Email from "../../../Types/Email";
import EmailMessage from "../../../Types/Email/EmailMessage";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * AN ON-CALL LEVEL READS WHAT ITS RECORD AFFECTS ONCE, HOWEVER MANY PEOPLE
 * IT PAGES (#12332).
 *
 * Each person a level pages is sent their rules that wait for nothing there
 * and then, and each email names what the incident or alert affects
 * (LinkedAffectedResources) - the same for all of them. Each email used to
 * read it for itself: a level paging ten people read it ten times, eighteen
 * reads each, on the path a page is timed on. The level pages its people
 * in one pass that shares its reads (SharedReads), so it is read once.
 *
 * The level's paging is real (startRuleExecution, pageRule, pageTargets);
 * each person's page builds the email the real builder builds - as their
 * email rule does - and the record's relations are answered the way the
 * database answers them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12332000-0000-4000-8000-000000000001",
);
const RULE_ID: ObjectID = new ObjectID("12332000-0000-4000-8000-0000000000e1");
const POLICY_ID: ObjectID = new ObjectID(
  "12332000-0000-4000-8000-0000000000d1",
);
const EXECUTION_LOG_ID: ObjectID = new ObjectID(
  "12332000-0000-4000-8000-0000000000f1",
);
const RECORD_ID: ObjectID = new ObjectID(
  "12332000-0000-4000-8000-0000000000f2",
);
const LOG_TIMELINE_ID: ObjectID = new ObjectID(
  "12332000-0000-4000-8000-0000000000f3",
);

// Ten people on the level, each with an email rule that waits for nothing.
const PEOPLE: Array<ObjectID> = Array.from(
  { length: 10 },
  (_value: unknown, index: number): ObjectID => {
    return new ObjectID(
      `12332000-0000-4000-8000-0000000001${String(index).padStart(2, "0")}`,
    );
  },
);

const RELATIONS: JSONObject = {
  monitors: [related("12332000-0000-4000-8000-0000000000a1", "checkout-web")],
  monitor: related("12332000-0000-4000-8000-0000000000a1", "checkout-web"),
  databaseServers: [
    related("12332000-0000-4000-8000-0000000000a2", "orders-db"),
  ],
  serviceLevelObjectives: [
    related("12332000-0000-4000-8000-0000000000a3", "Checkout availability"),
  ],
};

const NAMED: string = "checkout-web, orders-db, Checkout availability";

function related(id: string, name: string): JSONObject {
  return {
    _id: id,
    name: name,
    projectId: PROJECT_ID as unknown as JSONObject,
  };
}

function project(): Project {
  const acme: Project = new Project();
  acme.name = "Acme";
  return acme;
}

function incident(): Incident {
  const model: Incident = new Incident(RECORD_ID);
  model.projectId = PROJECT_ID;
  model.project = project();
  model.title = "Checkout is down";
  model.incidentNumber = 7;

  const state: IncidentState = new IncidentState();
  state.name = "Identified";
  model.currentIncidentState = state;

  const severity: IncidentSeverity = new IncidentSeverity();
  severity.name = "Major";
  model.incidentSeverity = severity;

  return model;
}

function alert(): Alert {
  const model: Alert = new Alert(RECORD_ID);
  model.projectId = PROJECT_ID;
  model.project = project();
  model.title = "Checkout availability is burning its error budget";
  model.alertNumber = 12;

  const state: AlertState = new AlertState();
  state.name = "Firing";
  model.currentAlertState = state;

  const severity: AlertSeverity = new AlertSeverity();
  severity.name = "High";
  model.alertSeverity = severity;

  return model;
}

function emailOf(userId: ObjectID): Email {
  return new Email(`person-${userId.toString().slice(-3)}@acme.test`);
}

type FindAllBySpy = SpyInstance<typeof IncidentService.findAllBy>;

// One row for the record, carrying each relation the read selected.
function answerRelationReads(
  service: typeof IncidentService | typeof AlertService,
): FindAllBySpy {
  return jest
    .spyOn(service as typeof IncidentService, "findAllBy")
    .mockImplementation((async (findAllBy: {
      select: JSONObject;
    }): Promise<Array<JSONObject>> => {
      const row: JSONObject = {
        _id: RECORD_ID.toString(),
        projectId: PROJECT_ID as unknown as JSONObject,
      };

      for (const column of Object.keys(findAllBy.select)) {
        if (column !== "_id" && column !== "projectId") {
          row[column] = RELATIONS[column] ?? null;
        }
      }

      return [row];
    }) as never);
}

interface SentEmail {
  userId: string;
  to: string;
  resourcesAffected: string;
}

describe("an on-call level's emails name what the record affects", () => {
  let sent: Array<SentEmail>;
  let failedPages: Array<string>;
  let timeline: Array<OnCallDutyPolicyExecutionLogTimeline>;

  async function buildEmail(
    userId: ObjectID,
    triggeredByAlertId: ObjectID | undefined,
  ): Promise<void> {
    const message: EmailMessage = triggeredByAlertId
      ? await UserNotificationRuleService.generateEmailTemplateForAlertCreated(
          emailOf(userId),
          alert(),
          LOG_TIMELINE_ID,
        )
      : await UserNotificationRuleService.generateEmailTemplateForIncidentCreated(
          emailOf(userId),
          incident(),
          LOG_TIMELINE_ID,
        );

    sent.push({
      userId: userId.toString(),
      to: message.toEmail.toString(),
      resourcesAffected: message.vars["resourcesAffected"] as string,
    });
  }

  async function pageTheLevel(record: "incident" | "alert"): Promise<void> {
    await OnCallDutyPolicyEscalationRuleService.startRuleExecution(RULE_ID, {
      projectId: PROJECT_ID,
      ...(record === "incident"
        ? {
            triggeredByIncidentId: RECORD_ID,
            userNotificationEventType:
              UserNotificationEventType.IncidentCreated,
          }
        : {
            triggeredByAlertId: RECORD_ID,
            userNotificationEventType: UserNotificationEventType.AlertCreated,
          }),
      onCallPolicyExecutionLogId: EXECUTION_LOG_ID,
      onCallPolicyId: POLICY_ID,
    });
  }

  beforeEach(() => {
    sent = [];
    failedPages = [];
    timeline = [];

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    // The level: ten people named by the rule, every one a member.
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleService, "findOneById")
      .mockResolvedValue({
        _id: RULE_ID.toString(),
        id: RULE_ID,
        order: 1,
        escalateAfterInMinutes: 10,
      } as unknown as OnCallDutyPolicyEscalationRule);
    jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
      .mockImplementation((async (data: {
        query: { _id?: { value?: Array<ObjectID> } };
      }) => {
        const ids: Array<string> = (data.query._id?.value || []).map(
          (id: ObjectID): string => {
            return id.toString();
          },
        );

        return timeline.filter(
          (row: OnCallDutyPolicyExecutionLogTimeline): boolean => {
            return ids.includes(row.id?.toString() || "");
          },
        );
      }) as never);
    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "create")
      .mockImplementation((async (data: {
        data: OnCallDutyPolicyExecutionLogTimeline;
      }) => {
        data.data.id = ObjectID.generate();
        timeline.push(data.data);
        return data.data;
      }) as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleUserService, "findBy")
      .mockImplementation((async () => {
        return PEOPLE.map((userId: ObjectID): { userId: ObjectID } => {
          return { userId };
        });
      }) as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleTeamService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleService, "getAwayOverrides")
      .mockResolvedValue(new Map() as never);
    jest.spyOn(ProjectMembership, "getMemberUserIds").mockResolvedValue(
      new Set<string>(
        PEOPLE.map((userId: ObjectID): string => {
          return userId.toString();
        }),
      ) as never,
    );

    /*
     * Each person's page sends their email rule's email: the builder the
     * rule's delivery calls (deliverNotificationForRule). A page whose email
     * could not be built is that person's failed page alone.
     */
    jest
      .spyOn(UserNotificationRuleService, "startUserNotificationRulesExecution")
      .mockImplementation((async (
        userId: ObjectID,
        options: { triggeredByAlertId?: ObjectID | undefined },
      ) => {
        try {
          await buildEmail(userId, options.triggeredByAlertId);
        } catch {
          failedPages.push(userId.toString());
        }
      }) as never);

    // The links the emails carry.
    const link: URL = URL.fromString("https://oneuptime.test/dashboard/r1");

    jest
      .spyOn(DatabaseConfig, "getHost")
      .mockResolvedValue(new Hostname("oneuptime.test"));
    jest
      .spyOn(DatabaseConfig, "getHttpProtocol")
      .mockResolvedValue(Protocol.HTTPS);
    jest.spyOn(AlertService, "getAlertLinkInDashboard").mockResolvedValue(link);
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(link);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a level paging ten people with an email rule each reads the incident's once", async () => {
    const reads: FindAllBySpy = answerRelationReads(IncidentService);

    await pageTheLevel("incident");

    expect(reads).toHaveBeenCalledTimes(1);

    // Everybody paged got their email, each naming every resource.
    expect(
      sent.map((email: SentEmail): string => {
        return email.userId;
      }),
    ).toEqual(
      PEOPLE.map((userId: ObjectID): string => {
        return userId.toString();
      }),
    );
    expect(
      new Set(
        sent.map((email: SentEmail) => {
          return email.to;
        }),
      ).size,
    ).toBe(10);

    for (const email of sent) {
      expect(email.resourcesAffected).toBe(NAMED);
    }

    expect(failedPages).toEqual([]);
  });

  test("a level paging ten people about an alert reads the alert's once", async () => {
    const reads: FindAllBySpy = answerRelationReads(AlertService);

    await pageTheLevel("alert");

    expect(reads).toHaveBeenCalledTimes(1);
    expect(sent).toHaveLength(10);

    for (const email of sent) {
      expect(email.resourcesAffected).toBe(NAMED);
    }
  });

  test("a level's reads end with it: the next level reads them again, once", async () => {
    const reads: FindAllBySpy = answerRelationReads(IncidentService);

    await pageTheLevel("incident");
    await pageTheLevel("incident");

    expect(reads).toHaveBeenCalledTimes(2);
    expect(sent).toHaveLength(20);
    expect(SharedReads.isSharing()).toBe(false);
  });

  test("a read that fails costs the one person's email, and the next person's email reads again", async () => {
    const reads: FindAllBySpy = answerRelationReads(IncidentService);
    reads.mockRejectedValueOnce(new Error("connection reset"));

    await pageTheLevel("incident");

    expect(failedPages).toEqual([PEOPLE[0]!.toString()]);
    expect(sent).toHaveLength(9);

    for (const email of sent) {
      expect(email.resourcesAffected).toBe(NAMED);
    }

    expect(reads).toHaveBeenCalledTimes(2);
  });

  test("outside a level - a worker sending a rule that waited - each email reads them, as before", async () => {
    const reads: FindAllBySpy = answerRelationReads(IncidentService);

    for (const userId of PEOPLE.slice(0, 3)) {
      await buildEmail(userId, undefined);
    }

    expect(reads).toHaveBeenCalledTimes(3);
    expect(sent).toHaveLength(3);

    for (const email of sent) {
      expect(email.resourcesAffected).toBe(NAMED);
    }
  });
});
