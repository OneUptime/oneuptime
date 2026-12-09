import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentInternalNote from "Common/Models/DatabaseModels/IncidentInternalNote";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import IncidentReminderRule from "Common/Models/DatabaseModels/IncidentReminderRule";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentVideoCall from "Common/Models/DatabaseModels/IncidentVideoCall";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Project from "Common/Models/DatabaseModels/Project";
import User from "Common/Models/DatabaseModels/User";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import { EmailEnvelope } from "Common/Types/Email/EmailMessage";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import ReminderTarget from "Common/Types/Reminder/ReminderTarget";
import Timezone from "Common/Types/Timezone";
import VideoCallProvider from "Common/Types/VideoCall/VideoCallProvider";
import { NotificationRuleUpdateKind } from "Common/Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { WorkspacePayloadButtons } from "Common/Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";

/*
 * Regression tests for the IncidentOwner:SendUnresolvedReminderNotification
 * cron's markdown fan-out. The job used to re-run
 * Markdown.convertToHTML(incident.description) INSIDE the per-owner loop even
 * though the description never varies per owner - N marked parses per
 * reminder. The perf fix hoists the conversion next to the already-hoisted
 * incidentViewLink, once per incident. These tests pin:
 *   1. exactly ONE convertToHTML call per incident regardless of owner count
 *      (the old code called it once PER OWNER),
 *   2. the vars dictionary each owner receives is byte-identical to what the
 *      old per-owner conversion produced,
 *   3. the timezone-dependent declaredAt var still varies per user,
 *   4. the zero-owner early return still converts nothing at all.
 *
 * The job registers itself via RunCron at import time and exports nothing, so
 * the Cron util is mocked to CAPTURE the handler (the same recorder the other
 * App/Tests/Workers/Jobs suites use) and each test drives one full tick.
 * Markdown itself is REAL (spied, not stubbed) so the pinned HTML is the
 * genuine marked output.
 *
 * The incidents due are read a page at a time (findBy) and each reminder is
 * moved on by one compare-and-set (OwnerReminderBacklog, issue #9019); the
 * incident's affected resources are read back through findAllBy.
 */

type CronHandler = () => Promise<void>;

/*
 * Captured cron handlers, keyed by job name. Must be declared before the job
 * import below so the mock factory closure can see it.
 */
const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * PasswordHash carries a pre-existing TS5.9 diagnostic that fails any suite
 * whose runtime require graph reaches it. Nothing password-related is under
 * test here, so the module is replaced WITH A FACTORY - an automock would
 * still require (and type-check) the real file.
 */
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentService", () => {
  return {
    __esModule: true,
    default: {
      findAllBy: jest.fn(),
      findBy: jest.fn(),
      findOneById: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
      onTriggerWorkflow: jest.fn(),
      updateOneById: jest.fn(),
      findOwners: jest.fn(),
      isIncidentResolved: jest.fn(),
      isIncidentAcknowledged: jest.fn(),
      getIncidentLinkInDashboard: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentReminderRuleService", () => {
  return {
    __esModule: true,
    default: {
      findMatchingRule: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getOwners: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserNotificationSettingService", () => {
  return {
    __esModule: true,
    default: {
      sendUserNotification: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/UserService", () => {
  return {
    __esModule: true,
    default: {
      getUserMarkdownString: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentFeedService", () => {
  return {
    __esModule: true,
    default: {
      createIncidentFeedItem: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentVideoCallService", () => {
  return {
    __esModule: true,
    default: {
      getCallsForIncident: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentInternalNoteService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentPublicNoteService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/PushNotificationUtil", () => {
  return {
    __esModule: true,
    default: {
      createGenericNotification: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Utils/WhatsAppTemplateUtil", () => {
  return {
    __esModule: true,
    createWhatsAppMessageFromTemplate: jest.fn(() => {
      return { templateVariables: {} };
    }),
  };
});

import IncidentFeedService from "Common/Server/Services/IncidentFeedService";
import IncidentInternalNoteService from "Common/Server/Services/IncidentInternalNoteService";
import IncidentPublicNoteService from "Common/Server/Services/IncidentPublicNoteService";
import IncidentReminderRuleService from "Common/Server/Services/IncidentReminderRuleService";
import IncidentService from "Common/Server/Services/IncidentService";
import IncidentVideoCallService from "Common/Server/Services/IncidentVideoCallService";
import ProjectService from "Common/Server/Services/ProjectService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import UserService from "Common/Server/Services/UserService";
import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import SlackActionType from "Common/Server/Utils/Workspace/Slack/Actions/ActionTypes";

// Imported for its side effect: RunCron (mocked above) records the handler.
import { useInMemoryOwnerNotificationDeliveries } from "Common/Tests/Helpers/InMemoryOwnerNotificationDeliveries";

import "../../../../FeatureSet/Workers/Jobs/IncidentOwners/SendUnresolvedReminderNotification";

import FeedMarkdown from "Common/Utils/Markdown/FeedMarkdown";
interface IncidentServiceMock {
  findAllBy: jest.Mock;
  findBy: jest.Mock;
  findOneById: jest.Mock;
  compareAndSetColumnsByIdWithoutHooks: jest.Mock;
  onTriggerWorkflow: jest.Mock;
  updateOneById: jest.Mock;
  findOwners: jest.Mock;
  isIncidentResolved: jest.Mock;
  isIncidentAcknowledged: jest.Mock;
  getIncidentLinkInDashboard: jest.Mock;
}

const incidentService: IncidentServiceMock =
  IncidentService as unknown as IncidentServiceMock;
const reminderRuleService: { findMatchingRule: jest.Mock } =
  IncidentReminderRuleService as unknown as { findMatchingRule: jest.Mock };
const projectService: { getOwners: jest.Mock } = ProjectService as unknown as {
  getOwners: jest.Mock;
};
const notificationService: { sendUserNotification: jest.Mock } =
  UserNotificationSettingService as unknown as {
    sendUserNotification: jest.Mock;
  };
const userService: { getUserMarkdownString: jest.Mock } =
  UserService as unknown as { getUserMarkdownString: jest.Mock };
const feedService: { createIncidentFeedItem: jest.Mock } =
  IncidentFeedService as unknown as { createIncidentFeedItem: jest.Mock };
const videoCallService: { getCallsForIncident: jest.Mock } =
  IncidentVideoCallService as unknown as { getCallsForIncident: jest.Mock };
const internalNoteService: { findOneBy: jest.Mock } =
  IncidentInternalNoteService as unknown as { findOneBy: jest.Mock };
const publicNoteService: { findOneBy: jest.Mock } =
  IncidentPublicNoteService as unknown as { findOneBy: jest.Mock };

const NOW: Date = new Date("2026-08-18T10:00:00.000Z");
const DECLARED_AT: Date = new Date("2026-08-18T08:00:00.000Z");

const PROJECT_ID: ObjectID = new ObjectID("project-1");
const INCIDENT_ID: ObjectID = new ObjectID("incident-1");
const INCIDENT_LINK: string = "https://oneuptime.test/dashboard/incident-1";

const DESCRIPTION_MARKDOWN: string = "**Everything** is on _fire_";

function makeIncident(description: string | undefined): Incident {
  const incident: Incident = new Incident(INCIDENT_ID);
  incident.projectId = PROJECT_ID;
  incident.title = "API is down";

  if (description !== undefined) {
    incident.description = description;
  }

  const project: Project = new Project();
  project.name = "Acme Status";
  incident.project = project;

  const severity: IncidentSeverity = new IncidentSeverity();
  severity.name = "Critical";
  incident.incidentSeverity = severity;

  const state: IncidentState = new IncidentState();
  state.name = "Investigating";
  incident.currentIncidentState = state;

  /*
   * With ids and the project: the job reads the incident's affected
   * resources back through IncidentService.findAllBy (mocked to return these
   * rows), and a resource of no known project is not named.
   */
  const monitorA: Monitor = new Monitor(new ObjectID("monitor-a"));
  monitorA.name = "API Monitor";
  monitorA.projectId = PROJECT_ID;
  const monitorB: Monitor = new Monitor(new ObjectID("monitor-b"));
  monitorB.name = "Web Monitor";
  monitorB.projectId = PROJECT_ID;
  incident.monitors = [monitorA, monitorB];

  incident.labels = [];
  incident.incidentNumber = 42;
  incident.declaredAt = DECLARED_AT;
  incident.createdAt = DECLARED_AT;
  incident.enableReminders = true;
  incident.reminderNotificationSentCount = 0;

  return incident;
}

function makeOwner(id: string, timezone?: Timezone | undefined): User {
  const user: User = new User(new ObjectID(id));

  if (timezone) {
    user.timezone = timezone;
  }

  return user;
}

// The vars of each sendUserNotification call's email envelope, in call order.
function sentVars(): Array<Dictionary<string>> {
  return notificationService.sendUserNotification.mock.calls.map(
    (args: Array<unknown>) => {
      return (args[0] as { emailEnvelope: EmailEnvelope }).emailEnvelope
        .vars as Dictionary<string>;
    },
  );
}

/*
 * The incident is due: the job's page read hands it back, and so does the
 * read of its affected resources.
 */
function due(incident: Incident): void {
  incidentService.findBy.mockResolvedValue([incident]);
  incidentService.findAllBy.mockResolvedValue([incident]);
}

async function runWorkerTick(): Promise<void> {
  const handler: CronHandler | undefined =
    mockCapturedJobs["IncidentOwner:SendUnresolvedReminderNotification"];

  if (!handler) {
    throw new Error(
      "IncidentOwner:SendUnresolvedReminderNotification did not register a cron handler - the RunCron mock never saw it.",
    );
  }

  await handler();
}

describe("IncidentOwner:SendUnresolvedReminderNotification worker", () => {
  let markdownSpy: jest.SpyInstance;

  afterEach(() => {
    jest.restoreAllMocks();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    /*
     * Whom each record tells is written down before it is taken, and each
     * owner told through it (OwnerNotificationDeliveries, #8199).
     */
    useInMemoryOwnerNotificationDeliveries();

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(NOW);
    });

    // Real conversion, spied - call counts are the regression under test.
    markdownSpy = jest.spyOn(Markdown, "convertToHTML");

    const rule: IncidentReminderRule = new IncidentReminderRule();
    rule.reminderIntervalInMinutes = 30;

    incidentService.findAllBy.mockResolvedValue([]);
    incidentService.findBy.mockResolvedValue([]);
    incidentService.compareAndSetColumnsByIdWithoutHooks.mockResolvedValue(
      true,
    );
    incidentService.onTriggerWorkflow.mockResolvedValue(undefined);
    incidentService.updateOneById.mockResolvedValue(undefined);
    incidentService.findOwners.mockResolvedValue([]);
    incidentService.isIncidentResolved.mockResolvedValue(false);
    incidentService.isIncidentAcknowledged.mockResolvedValue(false);
    incidentService.getIncidentLinkInDashboard.mockResolvedValue({
      toString: (): string => {
        return INCIDENT_LINK;
      },
    });
    reminderRuleService.findMatchingRule.mockResolvedValue(rule);
    projectService.getOwners.mockResolvedValue([]);
    notificationService.sendUserNotification.mockResolvedValue(undefined);
    userService.getUserMarkdownString.mockResolvedValue(
      FeedMarkdown.asMarkdown("[Owner](profile)"),
    );
    feedService.createIncidentFeedItem.mockResolvedValue(undefined);
    videoCallService.getCallsForIncident.mockResolvedValue([]);
    internalNoteService.findOneBy.mockResolvedValue(null);
    publicNoteService.findOneBy.mockResolvedValue(null);
  });

  test("converts the description ONCE per incident for 3 owners - not once per owner - and every owner gets byte-identical vars", async () => {
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([
      makeOwner("user-1"),
      makeOwner("user-2"),
      makeOwner("user-3"),
    ]);

    // What the old per-owner code produced for every owner, byte for byte.
    const expectedDescriptionHtml: string = await Markdown.convertToHTML(
      DESCRIPTION_MARKDOWN,
      MarkdownContentType.Email,
    );

    expect(expectedDescriptionHtml).toContain("<strong>Everything</strong>");

    markdownSpy.mockClear();

    await runWorkerTick();

    // THE regression: the old code converted once per owner (3 calls here).
    expect(markdownSpy).toHaveBeenCalledTimes(1);
    expect(markdownSpy).toHaveBeenCalledWith(
      DESCRIPTION_MARKDOWN,
      MarkdownContentType.Email,
    );

    // The view link was already hoisted before this fix - keep it that way.
    expect(incidentService.getIncidentLinkInDashboard).toHaveBeenCalledTimes(1);

    expect(notificationService.sendUserNotification).toHaveBeenCalledTimes(3);

    const allVars: Array<Dictionary<string>> = sentVars();

    const expectedVars: Dictionary<string> = {
      incidentTitle: "API is down",
      incidentNumber: "#42",
      projectName: "Acme Status",
      currentState: "Investigating",
      openDuration: OneUptimeDate.convertSecondsToDaysHoursMinutesAndSeconds(
        OneUptimeDate.getDifferenceInSeconds(NOW, DECLARED_AT),
      ),
      declaredAt: OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
        date: DECLARED_AT,
        timezones: [],
      }),
      incidentDescription: expectedDescriptionHtml,
      resourcesAffected: "API Monitor, Web Monitor",
      incidentSeverity: "Critical",
      incidentViewLink: INCIDENT_LINK,
      isOwner: "true",
    };

    expect(allVars).toEqual([expectedVars, expectedVars, expectedVars]);

    const emailEnvelope: EmailEnvelope = (
      notificationService.sendUserNotification.mock.calls[0]![0] as {
        emailEnvelope: EmailEnvelope;
      }
    ).emailEnvelope;

    expect(emailEnvelope.templateType).toBe(
      EmailTemplateType.IncidentOwnerUnresolvedReminder,
    );
    expect(emailEnvelope.subject).toBe(
      "[Reminder] Incident #42 is still Investigating - API is down",
    );

    // One feed item naming every notified owner, exactly as before.
    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
    expect(
      (
        feedService.createIncidentFeedItem.mock.calls[0]![0] as {
          moreInformationInMarkdown: string;
        }
      ).moreInformationInMarkdown,
    ).toBe("**Notified:** [Owner](profile)\n".repeat(3));
  });

  test("the timezone-dependent declaredAt var STAYS per-user while the description conversion is still shared", async () => {
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([
      makeOwner("user-1"),
      makeOwner("user-2", Timezone.AmericaNew_York),
    ]);

    markdownSpy.mockClear();

    await runWorkerTick();

    expect(markdownSpy).toHaveBeenCalledTimes(1);

    const allVars: Array<Dictionary<string>> = sentVars();

    expect(allVars).toHaveLength(2);
    expect(allVars[0]!["declaredAt"]).toBe(
      OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
        date: DECLARED_AT,
        timezones: [],
      }),
    );
    expect(allVars[1]!["declaredAt"]).toBe(
      OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
        date: DECLARED_AT,
        timezones: [Timezone.AmericaNew_York],
      }),
    );
    expect(allVars[0]!["declaredAt"]).not.toBe(allVars[1]!["declaredAt"]);

    // Every owner-invariant field is still identical across the two owners.
    const invariantFields0: Dictionary<string> = { ...allVars[0]! };
    const invariantFields1: Dictionary<string> = { ...allVars[1]! };
    delete invariantFields0["declaredAt"];
    delete invariantFields1["declaredAt"];

    expect(invariantFields0).toEqual(invariantFields1);
  });

  test("an incident with no owners at all converts NOTHING and sends nothing", async () => {
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([]);
    projectService.getOwners.mockResolvedValue([]);

    markdownSpy.mockClear();

    await runWorkerTick();

    expect(markdownSpy).not.toHaveBeenCalled();
    expect(incidentService.getIncidentLinkInDashboard).not.toHaveBeenCalled();
    expect(notificationService.sendUserNotification).not.toHaveBeenCalled();
    expect(feedService.createIncidentFeedItem).not.toHaveBeenCalled();
  });

  test("an empty description converts to the same (empty) HTML the old code produced, still exactly once", async () => {
    due(makeIncident(undefined));
    incidentService.findOwners.mockResolvedValue([
      makeOwner("user-1"),
      makeOwner("user-2"),
      makeOwner("user-3"),
    ]);

    const expectedEmptyHtml: string = await Markdown.convertToHTML(
      "",
      MarkdownContentType.Email,
    );

    markdownSpy.mockClear();

    await runWorkerTick();

    expect(markdownSpy).toHaveBeenCalledTimes(1);
    expect(markdownSpy).toHaveBeenCalledWith("", MarkdownContentType.Email);

    const allVars: Array<Dictionary<string>> = sentVars();

    expect(allVars).toHaveLength(3);

    for (const vars of allVars) {
      expect(vars["incidentDescription"]).toBe(expectedEmptyHtml);
    }
  });

  test("Project Owners (fallback) get the shared conversion too, without the isOwner flag", async () => {
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([]);
    projectService.getOwners.mockResolvedValue([
      makeOwner("project-owner-1"),
      makeOwner("project-owner-2"),
    ]);

    markdownSpy.mockClear();

    await runWorkerTick();

    expect(markdownSpy).toHaveBeenCalledTimes(1);
    expect(notificationService.sendUserNotification).toHaveBeenCalledTimes(2);

    const allVars: Array<Dictionary<string>> = sentVars();

    for (const vars of allVars) {
      expect(vars["isOwner"]).toBeUndefined();
    }
    expect(allVars[0]).toEqual(allVars[1]);
  });

  /*
   * Posted to the incident's channels as a reminder: a box of its own on a
   * rule's Updates step, so a channel takes reminders without everything
   * else, or everything else without them (#7938).
   */
  test("the feed item is posted to the channels as a reminder", async () => {
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);

    await runWorkerTick();

    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
    const feedCall: {
      feedInfoInMarkdown: string;
      workspaceNotification: {
        sendWorkspaceNotification: boolean;
        updateKinds: Array<NotificationRuleUpdateKind>;
        appendMessageBlocks?: Array<{
          workspaceType: WorkspaceType;
          messageBlocks: Array<WorkspacePayloadButtons>;
        }>;
      };
    } = feedService.createIncidentFeedItem.mock.calls[0]![0] as never;

    expect(feedCall.workspaceNotification.sendWorkspaceNotification).toBe(true);
    expect(feedCall.workspaceNotification.updateKinds).toEqual([
      NotificationRuleUpdateKind.Reminders,
    ]);
    expect(feedCall.workspaceNotification.appendMessageBlocks).toHaveLength(2);
    expect(
      feedCall.workspaceNotification.appendMessageBlocks!.map(
        (b: { workspaceType: WorkspaceType }) => {
          return b.workspaceType;
        },
      ),
    ).toEqual([WorkspaceType.Slack, WorkspaceType.MicrosoftTeams]);
  });

  test("enriches workspace reminder cards with active bridge join button, latest update note, affected resources, and custom rule message", async () => {
    const rule: IncidentReminderRule = new IncidentReminderRule();
    rule.reminderIntervalInMinutes = 30;
    rule.reminderTarget = ReminderTarget.OwnersAndWorkspaceChannels;
    rule.reminderMessage =
      "Please join the Teams bridge and share your 30-minute status update.";
    reminderRuleService.findMatchingRule.mockResolvedValue(rule);

    const call: IncidentVideoCall = new IncidentVideoCall();
    call.provider = VideoCallProvider.MicrosoftTeams;
    call.joinUrl =
      "https://teams.microsoft.com/l/meetup-join/19%3ameeting_12345/0";
    videoCallService.getCallsForIncident.mockResolvedValue([call]);

    // Older internal note vs newer public note: the newer public note wins.
    const internalNote: IncidentInternalNote = new IncidentInternalNote();
    internalNote.note = "Older internal triage note.";
    internalNote.createdAt = new Date(NOW.getTime() - 25 * 60 * 1000);
    internalNoteService.findOneBy.mockResolvedValue(internalNote);

    const publicNote: IncidentPublicNote = new IncidentPublicNote();
    publicNote.note = "Mitigation deployed to eu-west-1; monitoring recovery.";
    publicNote.postedAt = new Date(NOW.getTime() - 8 * 60 * 1000);
    publicNoteService.findOneBy.mockResolvedValue(publicNote);

    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);

    await runWorkerTick();

    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
    const feedCall: {
      feedInfoInMarkdown: string;
      workspaceNotification: {
        sendWorkspaceNotification: boolean;
        updateKinds: Array<NotificationRuleUpdateKind>;
        appendMessageBlocks: Array<{
          workspaceType: WorkspaceType;
          messageBlocks: Array<WorkspacePayloadButtons>;
        }>;
      };
    } = feedService.createIncidentFeedItem.mock.calls[0]![0] as never;

    expect(feedCall.feedInfoInMarkdown).toContain("API is down");
    expect(feedCall.feedInfoInMarkdown).toContain("**Critical**");
    expect(feedCall.feedInfoInMarkdown).toContain("**Investigating**");
    expect(feedCall.feedInfoInMarkdown).toContain("API Monitor, Web Monitor");
    expect(feedCall.feedInfoInMarkdown).toContain("Public note, 8 minutes ago");
    expect(feedCall.feedInfoInMarkdown).toContain(
      "Mitigation deployed to eu-west-1; monitoring recovery.",
    );
    expect(feedCall.feedInfoInMarkdown).not.toContain(
      "Older internal triage note.",
    );
    expect(feedCall.feedInfoInMarkdown).toContain(
      "https://teams.microsoft.com/l/meetup-join/19%3ameeting_12345/0",
    );
    expect(feedCall.feedInfoInMarkdown).toContain(
      "Please join the Teams bridge and share your 30-minute status update.",
    );

    const teamsButtons: WorkspacePayloadButtons =
      feedCall.workspaceNotification.appendMessageBlocks.find(
        (entry: { workspaceType: WorkspaceType }) => {
          return entry.workspaceType === WorkspaceType.MicrosoftTeams;
        },
      )!.messageBlocks[0]!;

    expect(teamsButtons.buttons[0]!.actionId).toBe(
      SlackActionType.JoinVideoCall,
    );
    expect(teamsButtons.buttons[0]!.isPrimary).toBe(true);
    expect(teamsButtons.buttons[0]!.url?.toString()).toBe(call.joinUrl);
  });

  test("WorkspaceChannelsOnly posts status check-ins to workspace channels without notifying owners or converting email HTML, even when owners exist or when there are zero owners", async () => {
    const rule: IncidentReminderRule = new IncidentReminderRule();
    rule.reminderIntervalInMinutes = 30;
    rule.reminderTarget = ReminderTarget.WorkspaceChannelsOnly;
    rule.reminderMessage = "30-minute status check-in.";
    reminderRuleService.findMatchingRule.mockResolvedValue(rule);

    // Case 1: Incident has owners, yet WorkspaceChannelsOnly skips all owner notifications.
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);
    markdownSpy.mockClear();

    await runWorkerTick();

    expect(notificationService.sendUserNotification).not.toHaveBeenCalled();
    expect(markdownSpy).not.toHaveBeenCalled();
    expect(
      incidentService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledTimes(1);
    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
    const firstFeedCall: {
      feedInfoInMarkdown: string;
      workspaceNotification: {
        sendWorkspaceNotification: boolean;
        updateKinds: Array<NotificationRuleUpdateKind>;
      };
    } = feedService.createIncidentFeedItem.mock.calls[0]![0] as never;
    expect(firstFeedCall.feedInfoInMarkdown).toContain(
      "Incident status check-in for",
    );
    expect(firstFeedCall.feedInfoInMarkdown).toContain(
      "30-minute status check-in.",
    );
    expect(firstFeedCall.workspaceNotification.sendWorkspaceNotification).toBe(
      true,
    );
    expect(firstFeedCall.workspaceNotification.updateKinds).toEqual([
      NotificationRuleUpdateKind.Reminders,
    ]);

    // Case 2: Incident has ZERO owners (neither incident nor project owners): still posts!
    jest.clearAllMocks();
    incidentService.compareAndSetColumnsByIdWithoutHooks.mockResolvedValue(
      true,
    );
    incidentService.isIncidentResolved.mockResolvedValue(false);
    incidentService.isIncidentAcknowledged.mockResolvedValue(false);
    incidentService.getIncidentLinkInDashboard.mockResolvedValue({
      toString: (): string => {
        return INCIDENT_LINK;
      },
    });
    reminderRuleService.findMatchingRule.mockResolvedValue(rule);
    videoCallService.getCallsForIncident.mockResolvedValue([]);
    internalNoteService.findOneBy.mockResolvedValue(null);
    publicNoteService.findOneBy.mockResolvedValue(null);
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([]);
    projectService.getOwners.mockResolvedValue([]);

    await runWorkerTick();

    expect(notificationService.sendUserNotification).not.toHaveBeenCalled();
    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
  });

  test("OwnersOnly reminds owners directly and writes feed entry without workspaceNotification", async () => {
    const rule: IncidentReminderRule = new IncidentReminderRule();
    rule.reminderIntervalInMinutes = 30;
    rule.reminderTarget = ReminderTarget.OwnersOnly;
    reminderRuleService.findMatchingRule.mockResolvedValue(rule);

    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);

    await runWorkerTick();

    expect(notificationService.sendUserNotification).toHaveBeenCalledTimes(1);
    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
    const feedCall: { workspaceNotification?: unknown } = feedService
      .createIncidentFeedItem.mock.calls[0]![0] as never;
    expect(feedCall.workspaceNotification).toBeUndefined();
  });

  test("continues sending reminders even if reading video calls or latest notes throws", async () => {
    videoCallService.getCallsForIncident.mockRejectedValue(
      new Error("video call query failed"),
    );
    internalNoteService.findOneBy.mockRejectedValue(
      new Error("internal note query failed"),
    );
    publicNoteService.findOneBy.mockRejectedValue(
      new Error("public note query failed"),
    );

    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);

    await runWorkerTick();

    expect(notificationService.sendUserNotification).toHaveBeenCalledTimes(1);
    expect(feedService.createIncidentFeedItem).toHaveBeenCalledTimes(1);
    const feedCall: { feedInfoInMarkdown: string } = feedService
      .createIncidentFeedItem.mock.calls[0]![0] as never;
    expect(feedCall.feedInfoInMarkdown).toContain(
      "No updates posted yet — please share the latest status.",
    );
  });

  /*
   * Moved on in one statement, round the hooks: no read and write of the
   * incident through updateOneById, no realtime event, and an On Update
   * trigger only for the workflows that watch the reminder's columns
   * (#9019).
   */
  test("the reminder is moved on by one compare-and-set, never through updateOneById", async () => {
    const incident: Incident = makeIncident(DESCRIPTION_MARKDOWN);
    incident.nextReminderNotificationAt = new Date("2026-08-18T09:59:00.000Z");
    due(incident);
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);

    await runWorkerTick();

    expect(incidentService.updateOneById).not.toHaveBeenCalled();
    expect(
      incidentService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledTimes(1);
    expect(
      incidentService.compareAndSetColumnsByIdWithoutHooks.mock.calls[0]![0],
    ).toEqual({
      id: INCIDENT_ID,
      data: {
        nextReminderNotificationAt: new Date(NOW.getTime() + 30 * 60 * 1000),
        reminderNotificationSentCount: 1,
      },
      expectedData: {
        nextReminderNotificationAt: new Date("2026-08-18T09:59:00.000Z"),
        reminderNotificationSentCount: 0,
      },
    });
    expect(notificationService.sendUserNotification).toHaveBeenCalledTimes(1);
  });

  test("REGRESSION: a reminder another run moved first is not sent again", async () => {
    due(makeIncident(DESCRIPTION_MARKDOWN));
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);
    incidentService.compareAndSetColumnsByIdWithoutHooks.mockResolvedValue(
      false,
    );

    // As the other run left it: sent, and counted.
    const sentElsewhere: Incident = makeIncident(DESCRIPTION_MARKDOWN);
    sentElsewhere.reminderNotificationSentCount = 1;
    incidentService.findOneById.mockResolvedValue(sentElsewhere);

    await runWorkerTick();

    expect(notificationService.sendUserNotification).not.toHaveBeenCalled();
    expect(feedService.createIncidentFeedItem).not.toHaveBeenCalled();
  });

  /*
   * The title is user text. Compiled again by the mailer, "{{ ... }}" in it
   * rendered as nothing and a lone "{{" stopped the email being sent.
   */
  test("a title quoting template syntax reaches the subject as written, marked literal", async () => {
    const incident: Incident = makeIncident(DESCRIPTION_MARKDOWN);
    incident.title = "Rollout of {{ .Values.image.tag }} stalled";
    due(incident);
    incidentService.findOwners.mockResolvedValue([makeOwner("user-1")]);

    await runWorkerTick();

    const emailEnvelope: EmailEnvelope = (
      notificationService.sendUserNotification.mock.calls[0]![0] as {
        emailEnvelope: EmailEnvelope;
      }
    ).emailEnvelope;

    expect(emailEnvelope.isSubjectLiteral).toBe(true);
    expect(emailEnvelope.subject).toBe(
      "[Reminder] Incident #42 is still Investigating - Rollout of {{ .Values.image.tag }} stalled",
    );
  });
});
