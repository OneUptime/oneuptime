import Alert from "../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import UserOnCallLog from "../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../Models/DatabaseModels/UserOnCallLogTimeline";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import AlertService from "../../../Server/Services/AlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import MailService from "../../../Server/Services/MailService";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyEscalationRuleTeamService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleTeamService";
import OnCallDutyPolicyEscalationRuleUserService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleUserService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import ShortLinkService from "../../../Server/Services/ShortLinkService";
import SmsService from "../../../Server/Services/SmsService";
import UserNotificationRuleService from "../../../Server/Services/UserNotificationRuleService";
import UserOnCallLogService from "../../../Server/Services/UserOnCallLogService";
import UserOnCallLogTimelineService from "../../../Server/Services/UserOnCallLogTimelineService";
import UserService from "../../../Server/Services/UserService";
import LinkedAffectedResources from "../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import logger from "../../../Server/Utils/Logger";
import OnCallPageLinkToken from "../../../Server/Utils/OnCall/OnCallPageLinkToken";
import OnCallPolicyIncidentRole from "../../../Server/Utils/OnCall/OnCallPolicyIncidentRole";
import OnCallRuleClaimsInFlight from "../../../Server/Utils/OnCall/OnCallRuleClaimsInFlight";
import SharedReads from "../../../Server/Utils/SharedReads";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import URL from "../../../Types/API/URL";
import EmailMessage from "../../../Types/Email/EmailMessage";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import PositiveNumber from "../../../Types/PositiveNumber";
import SMS from "../../../Types/SMS/SMS";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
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
 * AN ON-CALL LEVEL READS WHAT ITS PAGES SAY ALIKE ONCE (#12333).
 *
 * Everybody one level pages is sent their rules that wait for nothing there
 * and then, and the messages of each say the same things of the page: the
 * run it is part of - a page again? who paged? an observer's page? - the
 * record it is about, the project's Twilio settings. Each person's start
 * and each of their rules read these for themselves: a level paging ten
 * people with three rules each read the run 100 times and the incident 40,
 * and every email read the project's Twilio settings twice. The level pages
 * its people in one pass that shares its reads (SharedReads): each is read
 * once, the Twilio settings only for a rule that texts or calls, and each
 * person's language once for all of their rules.
 *
 * The paging is real - the level (startRuleExecution), each person's page
 * (startUserNotificationRulesExecution), its start (UserOnCallLogService
 * .onCreateSuccess) and each rule's delivery (executeNotificationRuleItem)
 * with the real message builders - down to the senders, which stand in for
 * the mail server and Twilio.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12333000-0000-4000-8000-000000000001",
);
const RULE_ID: ObjectID = new ObjectID("12333000-0000-4000-8000-0000000000e1");
const POLICY_ID: ObjectID = new ObjectID(
  "12333000-0000-4000-8000-0000000000d1",
);
const EXECUTION_LOG_ID: ObjectID = new ObjectID(
  "12333000-0000-4000-8000-0000000000f1",
);
const RECORD_ID: ObjectID = new ObjectID(
  "12333000-0000-4000-8000-0000000000f2",
);
// Who starts the policy by hand, in the test of one.
const PAGER_ID: ObjectID = new ObjectID("12333000-0000-4000-8000-0000000000b1");

// Ten people on the level.
const PEOPLE: Array<ObjectID> = Array.from(
  { length: 10 },
  (_value: unknown, index: number): ObjectID => {
    return new ObjectID(
      `12333000-0000-4000-8000-0000000001${String(index).padStart(2, "0")}`,
    );
  },
);

/*
 * Each person's three rules that wait for nothing: the person's place on
 * the level, then the rule's, at the end of its id.
 */
function rulesOf(person: number): Array<ObjectID> {
  return [0, 1, 2].map((rule: number): ObjectID => {
    return new ObjectID(
      `12333000-0000-4000-8000-000000002${String(person).padStart(2, "0")}${rule}`,
    );
  });
}

function personOf(ruleId: ObjectID): number {
  return Number(ruleId.toString().slice(-3, -1));
}

function placeOf(ruleId: ObjectID): number {
  return Number(ruleId.toString().slice(-1));
}

function emailOf(person: number): string {
  return `person-${person}@acme.test`;
}

function phoneOf(person: number): string {
  return `+1555010${String(person).padStart(4, "0")}`;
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
  model.incidentSeverityId = new ObjectID(
    "12333000-0000-4000-8000-0000000000c1",
  );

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
  model.alertSeverityId = new ObjectID("12333000-0000-4000-8000-0000000000c2");

  const state: AlertState = new AlertState();
  state.name = "Firing";
  model.currentAlertState = state;

  const severity: AlertSeverity = new AlertSeverity();
  severity.name = "High";
  model.alertSeverity = severity;

  return model;
}

// The run the level is part of: OneUptime's own, a first page.
function run(): OnCallDutyPolicyExecutionLog {
  const model: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog(
    EXECUTION_LOG_ID,
  );
  model.onCallDutyPolicyId = POLICY_ID;

  const policy: OnCallDutyPolicy = new OnCallDutyPolicy(POLICY_ID);
  policy.name = "Checkout";
  model.onCallDutyPolicy = policy;

  return model;
}

// What each rule texts or emails: the person's own methods.
type RuleMethod = "email" | "sms";

interface Sent {
  to: string;
  subject: string;
  // Who started the policy, and the level that pages the person.
  personPageInfo: string | undefined;
}

type ReadSpy = SpyInstance<(...args: Array<never>) => Promise<unknown>>;

type RunRead = { select?: Record<string, unknown> | undefined };

/*
 * Whether a read of the run is one its pages' messages make (readRunOfAPage):
 * the one select that names who paged. A level reads its run once more as it
 * starts, to merge pages (OnCallPageMerge.findCovers), with a select of its
 * own - once a level, as it always did.
 */
function isMessagesRead(read: RunRead | undefined): boolean {
  return Boolean(read?.select?.["triggeredByUser"]);
}

describe("an on-call level reads what its pages say alike once", () => {
  let methodsOfEachPerson: Array<RuleMethod>;
  let emails: Array<Sent>;
  let texts: Array<string>;
  let timeline: Array<OnCallDutyPolicyExecutionLogTimeline>;
  let runReads: ReadSpy;
  let incidentReads: ReadSpy;
  let alertReads: ReadSpy;
  let twilioReads: ReadSpy;
  let languageReads: ReadSpy;

  // The reads of the run its pages' messages made, as they made them.
  function messagesReadsOfTheRun(): Array<RunRead> {
    return runReads.mock.calls
      .map((call: Array<never>): RunRead => {
        return call[0] as unknown as RunRead;
      })
      .filter((read: RunRead): boolean => {
        return isMessagesRead(read);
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
    methodsOfEachPerson = ["email", "email", "email"];
    emails = [];
    texts = [];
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
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "updateOneById")
      .mockResolvedValue(undefined as never);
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
      .spyOn(OnCallDutyPolicyEscalationRuleService, "getAwayOverride")
      .mockResolvedValue(null);
    jest.spyOn(ProjectMembership, "getMemberUserIds").mockResolvedValue(
      new Set<string>(
        PEOPLE.map((userId: ObjectID): string => {
          return userId.toString();
        }),
      ) as never,
    );

    /*
     * Each person's page: their log is written, and its start runs as the
     * database's create runs it - the rules that wait for nothing, now.
     * Their three rules, by their place on the level.
     */
    let pagedNow: number = -1;

    jest
      .spyOn(UserOnCallLogService, "create")
      .mockImplementation((async (createBy: { data: UserOnCallLog }) => {
        createBy.data.id = ObjectID.generate();
        pagedNow = PEOPLE.findIndex((userId: ObjectID): boolean => {
          return userId.toString() === createBy.data.userId?.toString();
        });

        return await (
          UserOnCallLogService as unknown as {
            onCreateSuccess: (
              onCreate: unknown,
              createdItem: UserOnCallLog,
            ) => Promise<UserOnCallLog>;
          }
        ).onCreateSuccess(
          { createBy: createBy, carryForward: null },
          createBy.data,
        );
      }) as never);
    jest
      .spyOn(UserOnCallLogService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(UserNotificationRuleService, "countBy")
      .mockResolvedValue(new PositiveNumber(3) as never);
    jest
      .spyOn(UserNotificationRuleService, "findBy")
      .mockImplementation((async () => {
        return rulesOf(pagedNow).map((ruleId: ObjectID) => {
          return { _id: ruleId.toString(), id: ruleId };
        });
      }) as never);

    // Each rule: the person's email, or their phone for a text.
    jest
      .spyOn(UserNotificationRuleService, "findOneById")
      .mockImplementation((async (data: { id: ObjectID }) => {
        const person: number = personOf(data.id);
        const userId: ObjectID = PEOPLE[person]!;
        const method: RuleMethod = methodsOfEachPerson[placeOf(data.id)]!;

        return {
          _id: data.id.toString(),
          id: data.id,
          userId: userId,
          ...(method === "email"
            ? {
                userEmail: {
                  id: data.id,
                  email: emailOf(person),
                  isVerified: true,
                  userId: userId,
                },
              }
            : {
                userSms: {
                  id: data.id,
                  phone: new Phone(phoneOf(person)),
                  isVerified: true,
                  userId: userId,
                },
              }),
        } as unknown as UserNotificationRule;
      }) as never);
    jest
      .spyOn(UserOnCallLogService, "claimNotificationRuleExecution")
      .mockResolvedValue(true as never);
    jest
      .spyOn(OnCallRuleClaimsInFlight, "keep")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OnCallRuleClaimsInFlight, "forget")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(UserOnCallLogTimelineService, "create")
      .mockImplementation((async (data: { data: UserOnCallLogTimeline }) => {
        data.data.id = ObjectID.generate();
        return data.data;
      }) as never);
    jest
      .spyOn(UserOnCallLogTimelineService, "updateOneById")
      .mockResolvedValue(undefined as never);

    // What the paged join, and the role the policy gives them: not read here.
    jest
      .spyOn(
        UserNotificationRuleService,
        "runWorkspaceRulesForOnCallNotification",
      )
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OnCallPolicyIncidentRole, "giveRoleToPagedPerson")
      .mockResolvedValue(undefined as never);

    // The senders.
    jest.spyOn(MailService, "sendMail").mockImplementation((async (
      message: EmailMessage,
    ) => {
      emails.push({
        to: message.toEmail.toString(),
        subject: message.subject,
        personPageInfo: message.vars["personPageInfo"] as string | undefined,
      });
    }) as never);
    jest.spyOn(SmsService, "sendSms").mockImplementation((async (
      message: SMS,
    ) => {
      texts.push(message.to.toString());
    }) as never);

    // What the messages link to.
    jest
      .spyOn(OnCallPageLinkToken, "sign")
      .mockImplementation(
        (data: { userOnCallLogTimelineId: ObjectID }): string => {
          return `token-of-${data.userOnCallLogTimelineId.toString()}`;
        },
      );
    jest
      .spyOn(DatabaseConfig, "getHost")
      .mockResolvedValue(new Hostname("oneuptime.test"));
    jest
      .spyOn(DatabaseConfig, "getHttpProtocol")
      .mockResolvedValue(Protocol.HTTPS);
    jest.spyOn(ShortLinkService, "saveShortLinkFor").mockImplementation((async (
      link: URL,
    ) => {
      return { shortId: link.toString().length.toString() };
    }) as never);
    jest
      .spyOn(ShortLinkService, "getShortenedUrl")
      .mockImplementation((async (link: { shortId: string }) => {
        return URL.fromString(`https://oneuptime.test/l/${link.shortId}`);
      }) as never);

    const link: URL = URL.fromString("https://oneuptime.test/dashboard/r1");

    jest.spyOn(AlertService, "getAlertLinkInDashboard").mockResolvedValue(link);
    jest
      .spyOn(IncidentService, "getIncidentLinkInDashboard")
      .mockResolvedValue(link);
    jest
      .spyOn(LinkedAffectedResources, "readForIncident")
      .mockResolvedValue([] as never);
    jest
      .spyOn(LinkedAffectedResources, "readForAlert")
      .mockResolvedValue([] as never);

    // The reads counted: what every page of the level says alike, and each person's language.
    runReads = jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "findOneById")
      .mockImplementation((async () => {
        return run();
      }) as never) as unknown as ReadSpy;
    incidentReads = jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation((async () => {
        return incident();
      }) as never) as unknown as ReadSpy;
    alertReads = jest
      .spyOn(AlertService, "findOneById")
      .mockImplementation((async () => {
        return alert();
      }) as never) as unknown as ReadSpy;
    twilioReads = jest
      .spyOn(ProjectCallSMSConfigService, "getProjectDefaultTwilioConfig")
      .mockResolvedValue(undefined as never) as unknown as ReadSpy;
    languageReads = jest
      .spyOn(UserService, "findOneById")
      .mockImplementation((async () => {
        const user: User = new User();
        user.language = "en";
        return user;
      }) as never) as unknown as ReadSpy;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("ten people, three email rules each, about an incident: the run once, the incident once, each person's language once, no Twilio settings", async () => {
    await pageTheLevel("incident");

    // Everybody paged got all three of their emails.
    expect(emails).toHaveLength(30);

    for (let person: number = 0; person < 10; person++) {
      expect(
        emails.filter((email: Sent): boolean => {
          return email.to === emailOf(person);
        }),
      ).toHaveLength(3);
    }

    // A first page's subject: nothing read once said less.
    for (const email of emails) {
      expect(email.subject).toContain("Checkout is down");
    }

    // The run: once for every page's messages, where each read it 3 times a rule and once a person.
    expect(messagesReadsOfTheRun()).toHaveLength(1);
    // And once as the level starts, to merge pages, as it always was.
    expect(runReads).toHaveBeenCalledTimes(2);
    expect(incidentReads).toHaveBeenCalledTimes(1);
    expect(languageReads).toHaveBeenCalledTimes(10);
    expect(twilioReads).not.toHaveBeenCalled();
    expect(SharedReads.isSharing()).toBe(false);
  });

  test("about an alert: the run once, the alert once", async () => {
    await pageTheLevel("alert");

    expect(emails).toHaveLength(30);

    for (const email of emails) {
      expect(email.subject).toContain(
        "Checkout availability is burning its error budget",
      );
    }

    expect(messagesReadsOfTheRun()).toHaveLength(1);
    expect(alertReads).toHaveBeenCalledTimes(1);
    expect(incidentReads).not.toHaveBeenCalled();
    expect(twilioReads).not.toHaveBeenCalled();
  });

  test("the run and the record are read with everything every page's messages ask of them", async () => {
    await pageTheLevel("incident");

    const runRead: RunRead | undefined = messagesReadsOfTheRun()[0];

    // A page again, a person's page or a policy started by hand, an observer's page.
    expect(runRead?.select).toMatchObject({
      pageAgainNumber: true,
      onCallDutyPolicy: { name: true, acknowledgementTimeoutInMinutes: true },
      triggeredByUserId: true,
      triggeredByWorkflowId: true,
      triggeredByUser: { name: true, email: true },
      pageMessage: true,
      isObserverPage: true,
      userNotificationEventType: true,
    });

    const incidentRead: { select: Record<string, unknown> } = incidentReads.mock
      .calls[0]![0] as unknown as { select: Record<string, unknown> };

    // The messages' fields, and the severity each person's rules are picked by.
    expect(incidentRead.select).toMatchObject({
      title: true,
      description: true,
      project: { name: true },
      currentIncidentState: { name: true, color: true },
      incidentSeverityId: true,
      incidentSeverity: { name: true, color: true },
      rootCause: true,
      incidentNumber: true,
    });
  });

  test("a rule that texts: the project's SMS settings, once for the level; its call settings never", async () => {
    methodsOfEachPerson = ["email", "sms", "email"];

    await pageTheLevel("incident");

    expect(emails).toHaveLength(20);
    expect(texts).toHaveLength(10);

    expect(twilioReads).toHaveBeenCalledTimes(1);
    expect(twilioReads.mock.calls[0]).toEqual([
      PROJECT_ID,
      TwilioMessageKind.SMS,
    ]);
  });

  test("a policy somebody started by hand: each email names them and the level, which is read once for the level", async () => {
    runReads.mockImplementation((async () => {
      const startedByHand: OnCallDutyPolicyExecutionLog = run();
      startedByHand.triggeredByUserId = PAGER_ID;

      const pager: User = new User(PAGER_ID);
      pager.name = "Alice Kim" as never;
      startedByHand.triggeredByUser = pager;

      return startedByHand;
    }) as never);

    await pageTheLevel("incident");

    expect(emails).toHaveLength(30);

    for (const email of emails) {
      expect(email.personPageInfo).toContain("Alice Kim started Checkout");
      expect(email.personPageInfo).toContain(
        "because you're on level 1 of Checkout",
      );
    }

    // The level each email names (its rule's order): one read, not thirty.
    const levelReads: Array<unknown> = (
      OnCallDutyPolicyEscalationRuleService.findOneById as unknown as ReadSpy
    ).mock.calls.filter((call: Array<never>): boolean => {
      return (
        JSON.stringify((call[0] as unknown as { select?: unknown }).select) ===
        JSON.stringify({ order: true })
      );
    });

    expect(levelReads).toHaveLength(1);
    expect(messagesReadsOfTheRun()).toHaveLength(1);
  });

  test("a level's reads end with it: the next level reads them again, once", async () => {
    await pageTheLevel("incident");
    await pageTheLevel("incident");

    expect(emails).toHaveLength(60);
    expect(messagesReadsOfTheRun()).toHaveLength(2);
    expect(incidentReads).toHaveBeenCalledTimes(2);
    expect(languageReads).toHaveBeenCalledTimes(20);
  });

  test("a read of the run that fails: that page is worded as a first page, and the next reader reads again", async () => {
    let isFailed: boolean = false;

    runReads.mockImplementation((async (read: RunRead) => {
      // The first read the messages make fails.
      if (isMessagesRead(read) && !isFailed) {
        isFailed = true;
        throw new Error("connection reset");
      }

      return run();
    }) as never);

    await pageTheLevel("incident");

    // Nobody's page held back for it, nor worded otherwise.
    expect(emails).toHaveLength(30);

    for (const email of emails) {
      expect(email.subject).toContain("Checkout is down");
      expect(email.personPageInfo).toBeUndefined();
    }

    // The failed read, then one read kept for the rest of the level.
    expect(isFailed).toBe(true);
    expect(messagesReadsOfTheRun()).toHaveLength(2);
  });

  test("outside a level - a rule the worker sends later - one delivery reads the run once for its three readers, and the incident once", async () => {
    await UserNotificationRuleService.executeNotificationRuleItem(
      rulesOf(3)[0]!,
      {
        userNotificationLogId: ObjectID.generate(),
        projectId: PROJECT_ID,
        triggeredByIncidentId: RECORD_ID,
        userNotificationEventType: UserNotificationEventType.IncidentCreated,
        onCallPolicyExecutionLogId: EXECUTION_LOG_ID,
        onCallPolicyId: POLICY_ID,
        onCallPolicyEscalationRuleId: RULE_ID,
      },
    );

    expect(emails).toEqual([
      expect.objectContaining({ to: emailOf(3) }) as unknown as Sent,
    ]);
    expect(runReads).toHaveBeenCalledTimes(1);
    expect(incidentReads).toHaveBeenCalledTimes(1);
    expect(twilioReads).not.toHaveBeenCalled();

    // And the next delivery, a pass of its own, reads them again.
    await UserNotificationRuleService.executeNotificationRuleItem(
      rulesOf(3)[1]!,
      {
        userNotificationLogId: ObjectID.generate(),
        projectId: PROJECT_ID,
        triggeredByIncidentId: RECORD_ID,
        userNotificationEventType: UserNotificationEventType.IncidentCreated,
        onCallPolicyExecutionLogId: EXECUTION_LOG_ID,
        onCallPolicyId: POLICY_ID,
        onCallPolicyEscalationRuleId: RULE_ID,
      },
    );

    expect(emails).toHaveLength(2);
    expect(runReads).toHaveBeenCalledTimes(2);
    expect(incidentReads).toHaveBeenCalledTimes(2);
  });
});
