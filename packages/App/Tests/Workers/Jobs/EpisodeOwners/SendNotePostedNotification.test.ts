import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeInternalNote from "Common/Models/DatabaseModels/IncidentEpisodeInternalNote";
import IncidentEpisodePublicNote from "Common/Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Project from "Common/Models/DatabaseModels/Project";
import User from "Common/Models/DatabaseModels/User";
import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import OwnerNotificationFeedText from "Common/Server/Utils/Notification/OwnerNotificationFeedText";
import Dictionary from "Common/Types/Dictionary";
import Email from "Common/Types/Email";
import { EmailEnvelope } from "Common/Types/Email/EmailMessage";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import Name from "Common/Types/Name";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import {
  OwnerNotificationDeliveryStatus,
  OwnerNotificationKind,
} from "Common/Types/Notification/OwnerNotificationDelivery";
import ObjectID from "Common/Types/ObjectID";
import { buildNotificationSms } from "Common/Utils/Sms/NotificationSms";
import fs from "fs";
import Handlebars from "handlebars";
import Path from "path";

/*
 * AN INCIDENT EPISODE'S OWNERS ARE TOLD OF EACH NOTE POSTED ON IT - A
 * PUBLIC ONE TOO (#12667) (IncidentEpisodeOwner:SendsNotePostedEmail).
 *
 * An incident's owners are told of a public note posted on it as of a
 * private one; an episode's were told of its private notes only, though an
 * episode's public notes go to its status pages, its subscribers and its
 * chat channels. The job now tells them of both, as the incident's does:
 *
 *   - a public note once it is published - read, and taken, only while it
 *     is: one waiting for approval tells nobody until it is published;
 *   - the email names it a public note (the template's "Public Note:"),
 *     and says nothing else that a private note's does not: the same
 *     subject, SMS, call, push and WhatsApp message;
 *   - a private note's notification is as it was, word for word.
 *
 * The real job runs with the services it reads and writes mocked, and the
 * delivery table held in memory as Postgres answers it
 * (InMemoryOwnerNotificationDeliveries). How a run that stopped part way is
 * taken up is OwnerNotificationJobsSurviveAStop's.
 */

type CronHandler = () => Promise<void>;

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

// A pre-existing TS5.9 diagnostic in PasswordHash fails any suite that loads it.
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

jest.mock("Common/Server/Services/IncidentEpisodeService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneById: jest.fn(),
      findOwners: jest.fn(),
      getEpisodeLinkInDashboard: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentEpisodePublicNoteService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentEpisodeInternalNoteService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneById: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/IncidentEpisodeFeedService", () => {
  return {
    __esModule: true,
    default: { createIncidentEpisodeFeedItem: jest.fn() },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: { getOwners: jest.fn() } };
});

// The owners a later run takes up are read back by their ids.
jest.mock("Common/Server/Services/UserService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/UserNotificationSettingService", () => {
  return { __esModule: true, default: { sendUserNotification: jest.fn() } };
});

jest.mock("Common/Server/Utils/PushNotificationUtil", () => {
  return {
    __esModule: true,
    default: { createGenericNotification: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/WhatsAppTemplateUtil", () => {
  return { __esModule: true, createWhatsAppMessageFromTemplate: jest.fn() };
});

import IncidentEpisodeFeedService from "Common/Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeInternalNoteService from "Common/Server/Services/IncidentEpisodeInternalNoteService";
import IncidentEpisodePublicNoteService from "Common/Server/Services/IncidentEpisodePublicNoteService";
import IncidentEpisodeService from "Common/Server/Services/IncidentEpisodeService";
import ProjectService from "Common/Server/Services/ProjectService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import UserService from "Common/Server/Services/UserService";
import PushNotificationUtil from "Common/Server/Utils/PushNotificationUtil";
import { createWhatsAppMessageFromTemplate } from "Common/Server/Utils/WhatsAppTemplateUtil";
import {
  InMemoryOwnerNotificationDeliveries,
  useInMemoryOwnerNotificationDeliveries,
  usersNamedBy,
} from "Common/Tests/Helpers/InMemoryOwnerNotificationDeliveries";

/*
 * The product's own `concat` / `ifCond` helpers, registered as an import
 * side effect, so the email renders with what ships.
 */
import "../../../../FeatureSet/Notification/Utils/Handlebars";

// Imported for its side effect: RunCron (mocked above) records the handler.
import "../../../../FeatureSet/Workers/Jobs/IncidentEpisodeOwners/SendNotePostedNotification";

const JOB_NAME: string = "IncidentEpisodeOwner:SendsNotePostedEmail";

const PROJECT_ID: ObjectID = new ObjectID(
  "12667000-0000-4000-8000-0000000000a0",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "12667000-0000-4000-8000-0000000000a1",
);
const PUBLIC_NOTE_ID: ObjectID = new ObjectID(
  "12667000-0000-4000-8000-0000000000b1",
);
const PRIVATE_NOTE_ID: ObjectID = new ObjectID(
  "12667000-0000-4000-8000-0000000000b2",
);
const EPISODE_LINK: string = "https://oneuptime.test/dashboard/episode-3";

const PUBLIC_NOTE_TEXT: string = "Payments are **back**";
const PRIVATE_NOTE_TEXT: string = "Rolled back the deploy";

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "FeatureSet",
  "Notification",
  "Templates",
);

function makeOwner(name: string): User {
  const user: User = new User(new ObjectID(name));
  user.name = new Name(`Owner ${name}`);
  user.email = new Email(`${name}@acme.test`);
  return user;
}

const ANA: User = makeOwner("ana");
const BO: User = makeOwner("bo");
const CARA: User = makeOwner("cara");

function episode(): IncidentEpisode {
  const record: IncidentEpisode = new IncidentEpisode(EPISODE_ID);
  record.projectId = PROJECT_ID;
  const project: Project = new Project();
  project.name = "Acme";
  record.project = project;
  record.title = "Checkout is flapping";
  record.description = "Three incidents in an hour";
  record.episodeNumber = 3;
  record.episodeNumberWithPrefix = "EPI-3";
  const state: IncidentState = new IncidentState();
  state.name = "Active";
  record.currentIncidentState = state;
  const severity: IncidentSeverity = new IncidentSeverity();
  severity.name = "Major";
  record.incidentSeverity = severity;
  return record;
}

function publicNote(): IncidentEpisodePublicNote {
  const note: IncidentEpisodePublicNote = new IncidentEpisodePublicNote(
    PUBLIC_NOTE_ID,
  );
  note.projectId = PROJECT_ID;
  note.incidentEpisodeId = EPISODE_ID;
  note.note = PUBLIC_NOTE_TEXT;
  return note;
}

function privateNote(): IncidentEpisodeInternalNote {
  const note: IncidentEpisodeInternalNote = new IncidentEpisodeInternalNote(
    PRIVATE_NOTE_ID,
  );
  note.projectId = PROJECT_ID;
  note.incidentEpisodeId = EPISODE_ID;
  note.note = PRIVATE_NOTE_TEXT;
  return note;
}

interface Mocked {
  [method: string]: jest.Mock;
}

const episodeService: Mocked = IncidentEpisodeService as unknown as Mocked;
const publicNoteService: Mocked =
  IncidentEpisodePublicNoteService as unknown as Mocked;
const privateNoteService: Mocked =
  IncidentEpisodeInternalNoteService as unknown as Mocked;
const feedService: Mocked = IncidentEpisodeFeedService as unknown as Mocked;
const projectService: Mocked = ProjectService as unknown as Mocked;
const userService: Mocked = UserService as unknown as Mocked;
const notificationService: Mocked =
  UserNotificationSettingService as unknown as Mocked;

// One notification as it was handed to UserNotificationSettingService.
interface Sent {
  userId: ObjectID;
  projectId: ObjectID;
  emailEnvelope: EmailEnvelope;
  smsMessage: { message: string };
  callRequestMessage: unknown;
  pushNotificationMessage: unknown;
  whatsAppMessage: unknown;
  incidentEpisodeId: ObjectID;
  eventType: NotificationSettingEventType;
}

/*
 * The notes the services hold: each there or not, published or not, and
 * whether a run took it (marked it told).
 */
interface World {
  hasPublicNote: boolean;
  isPublished: boolean;
  isPublicNoteTaken: boolean;
  hasPrivateNote: boolean;
  isPrivateNoteTaken: boolean;
}

let world: World;
let deliveries: InMemoryOwnerNotificationDeliveries;

async function runJob(): Promise<void> {
  const handler: CronHandler | undefined = mockCapturedJobs[JOB_NAME];

  if (!handler) {
    throw new Error(`${JOB_NAME} registered no cron handler.`);
  }

  await handler();
}

function sent(): Array<Sent> {
  return notificationService["sendUserNotification"]!.mock.calls.map(
    (args: Array<unknown>): Sent => {
      return args[0] as Sent;
    },
  );
}

// Whom it was sent to, in order.
function sentTo(): Array<string> {
  return sent().map((each: Sent): string => {
    return each.userId.toString();
  });
}

function feedItems(): Array<{
  feedInfoInMarkdown: string;
  moreInformationInMarkdown: string;
}> {
  return feedService["createIncidentEpisodeFeedItem"]!.mock.calls.map(
    (args: Array<unknown>) => {
      return args[0] as {
        feedInfoInMarkdown: string;
        moreInformationInMarkdown: string;
      };
    },
  );
}

// The email as the owner reads it: the template rendered with what was sent.
function renderedEmail(each: Sent): string {
  // The template's file name: "IncidentEpisodeOwnerNotePosted.hbs".
  return Handlebars.compile(
    fs.readFileSync(
      Path.resolve(TEMPLATES_DIR, each.emailEnvelope.templateType || ""),
      { encoding: "utf8" },
    ),
  )(each.emailEnvelope.vars);
}

// The field of the email that names the note.
const NOTE_FIELD: RegExp = /(Public|Private) Note: /;

function noteFieldOf(html: string): string | undefined {
  return NOTE_FIELD.exec(html)?.[0];
}

beforeAll(() => {
  const partialsDir: string = Path.resolve(TEMPLATES_DIR, "Partials");

  for (const filename of fs.readdirSync(partialsDir)) {
    const matches: RegExpMatchArray | null = filename.match(/^(.*)\.hbs$/u);

    if (matches) {
      Handlebars.registerPartial(
        matches[1]!,
        fs.readFileSync(Path.resolve(partialsDir, filename), {
          encoding: "utf8",
        }),
      );
    }
  }
});

beforeEach(() => {
  jest.clearAllMocks();

  deliveries = useInMemoryOwnerNotificationDeliveries();
  world = {
    hasPublicNote: false,
    isPublished: true,
    isPublicNoteTaken: false,
    hasPrivateNote: false,
    isPrivateNoteTaken: false,
  };

  // The page's episodes, read with it; and the episode a later run reads again.
  episodeService["findBy"]!.mockImplementation(async () => {
    return [episode()];
  });
  episodeService["findOneById"]!.mockImplementation(async () => {
    return episode();
  });
  episodeService["findOwners"]!.mockResolvedValue([ANA, BO]);
  episodeService["getEpisodeLinkInDashboard"]!.mockResolvedValue(EPISODE_LINK);

  /*
   * A public note is read, a page at a time, as Postgres would answer the
   * job's query: while not told of yet, and - when the query asks for it -
   * published (OwnerNotificationBacklog, #8862). A later run reads it again
   * by its id the same way. The take is one compare-and-set that matches
   * the note as the query read it.
   */
  publicNoteService["findBy"]!.mockImplementation(
    async (data: { query: JSONObject }) => {
      const isDue: boolean =
        world.hasPublicNote &&
        !world.isPublicNoteTaken &&
        data.query["isOwnerNotified"] === false &&
        (data.query["isPublished"] !== true || world.isPublished);

      return isDue ? [publicNote()] : [];
    },
  );
  publicNoteService["findOneBy"]!.mockImplementation(
    async (data: { query: JSONObject }) => {
      return world.hasPublicNote &&
        (data.query["isPublished"] !== true || world.isPublished)
        ? publicNote()
        : null;
    },
  );
  publicNoteService["compareAndSetColumnsByIdWithoutHooks"]!.mockImplementation(
    async (data: { data: JSONObject; expectedData: JSONObject }) => {
      if (
        world.isPublicNoteTaken ||
        data.data["isOwnerNotified"] !== true ||
        data.expectedData["isOwnerNotified"] !== false ||
        (data.expectedData["isPublished"] === true && !world.isPublished)
      ) {
        return false;
      }

      world.isPublicNoteTaken = true;
      return true;
    },
  );

  privateNoteService["findBy"]!.mockImplementation(
    async (data: { query: JSONObject }) => {
      return world.hasPrivateNote &&
        !world.isPrivateNoteTaken &&
        data.query["isOwnerNotified"] === false
        ? [privateNote()]
        : [];
    },
  );
  privateNoteService["findOneById"]!.mockImplementation(async () => {
    return world.hasPrivateNote ? privateNote() : null;
  });
  privateNoteService[
    "compareAndSetColumnsByIdWithoutHooks"
  ]!.mockImplementation(
    async (data: { data: JSONObject; expectedData: JSONObject }) => {
      if (
        world.isPrivateNoteTaken ||
        data.data["isOwnerNotified"] !== true ||
        data.expectedData["isOwnerNotified"] !== false
      ) {
        return false;
      }

      world.isPrivateNoteTaken = true;
      return true;
    },
  );

  // What each builds, handed on as it was asked for: the test reads it back.
  (
    PushNotificationUtil.createGenericNotification as unknown as jest.Mock
  ).mockImplementation((input: unknown) => {
    return { generic: input };
  });
  (
    createWhatsAppMessageFromTemplate as unknown as jest.Mock
  ).mockImplementation((input: unknown) => {
    return { fromTemplate: input };
  });

  feedService["createIncidentEpisodeFeedItem"]!.mockResolvedValue(undefined);
  projectService["getOwners"]!.mockResolvedValue([]);
  userService["findBy"]!.mockImplementation(
    async (data: { query: JSONObject }) => {
      return usersNamedBy([ANA, BO, CARA], data.query);
    },
  );
  notificationService["sendUserNotification"]!.mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a public note posted on an incident episode (#12667)", () => {
  test("each owner is told once, the note named a public note, and the feed says whom it reached", async () => {
    world.hasPublicNote = true;

    await runJob();

    expect(sentTo()).toEqual(["ana", "bo"]);

    for (const each of sent()) {
      expect(each.eventType).toBe(
        NotificationSettingEventType.SEND_INCIDENT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION,
      );
      expect(each.incidentEpisodeId).toEqual(EPISODE_ID);
      expect(each.projectId).toEqual(PROJECT_ID);
      expect(each.emailEnvelope.templateType).toBe(
        EmailTemplateType.IncidentEpisodeOwnerNotePosted,
      );
      expect(each.emailEnvelope.subject).toBe(
        "[Update Incident Episode EPI-3] - Checkout is flapping",
      );
      expect(each.emailEnvelope.vars["note"]).toBe(
        await Markdown.convertToHTML(
          PUBLIC_NOTE_TEXT,
          MarkdownContentType.Email,
        ),
      );
      // Not a private note: the email names it public.
      expect(each.emailEnvelope.vars["isPrivateNote"]).toBeUndefined();
      expect(each.emailEnvelope.vars["isOwner"]).toBe("true");
    }

    expect(feedItems()).toEqual([
      expect.objectContaining({
        incidentEpisodeId: EPISODE_ID,
        projectId: PROJECT_ID,
        feedInfoInMarkdown: "Owners were notified of the new public note.",
        moreInformationInMarkdown: "- Owner ana\n- Owner bo\n",
      }),
    ]);

    // Its own kind of notification, of the note, each owner sent.
    expect(
      deliveries.rows.map((row: { kind: OwnerNotificationKind }) => {
        return row.kind;
      }),
    ).toEqual([
      OwnerNotificationKind.IncidentEpisodePublicNotePosted,
      OwnerNotificationKind.IncidentEpisodePublicNotePosted,
    ]);
    expect(deliveries.statusesOf(PUBLIC_NOTE_ID)).toEqual({
      ana: OwnerNotificationDeliveryStatus.Sent,
      bo: OwnerNotificationDeliveryStatus.Sent,
    });

    // Told of: the next run tells nobody again.
    await runJob();
    expect(sentTo()).toEqual(["ana", "bo"]);
  });

  test("the email reads 'Public Note:' with the note, where a private note's reads 'Private Note:'", async () => {
    world.hasPublicNote = true;
    world.hasPrivateNote = true;
    episodeService["findOwners"]!.mockResolvedValue([ANA]);

    await runJob();

    const [ofPublic, ofPrivate] = sent();
    const publicEmail: string = renderedEmail(ofPublic!);
    const privateEmail: string = renderedEmail(ofPrivate!);

    expect(noteFieldOf(publicEmail)).toBe("Public Note: ");
    expect(publicEmail).not.toContain("Private Note:");
    expect(publicEmail).toContain("Payments are <strong>back</strong>");

    expect(noteFieldOf(privateEmail)).toBe("Private Note: ");
    expect(privateEmail).not.toContain("Public Note:");
    expect(privateEmail).toContain(PRIVATE_NOTE_TEXT);
  });

  test("reads published notes only, and takes one only while it is published", async () => {
    world.hasPublicNote = true;

    await runJob();

    const pages: Array<Array<unknown>> =
      publicNoteService["findBy"]!.mock.calls;

    expect(pages.length).toBeGreaterThan(0);

    for (const page of pages) {
      expect((page[0] as { query: JSONObject }).query).toEqual(
        expect.objectContaining({ isOwnerNotified: false, isPublished: true }),
      );
    }

    expect(
      publicNoteService["compareAndSetColumnsByIdWithoutHooks"],
    ).toHaveBeenCalledTimes(1);
    expect(
      publicNoteService["compareAndSetColumnsByIdWithoutHooks"],
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        id: PUBLIC_NOTE_ID,
        data: { isOwnerNotified: true },
        expectedData: { isOwnerNotified: false, isPublished: true },
      }),
    );
  });

  test("a note waiting for approval tells nobody and is left to tell of: once published, its owners are told", async () => {
    world.hasPublicNote = true;
    world.isPublished = false;

    await runJob();

    expect(sentTo()).toEqual([]);
    expect(feedItems()).toEqual([]);
    expect(world.isPublicNoteTaken).toBe(false);
    expect(deliveries.rows).toEqual([]);

    // Approved: the next run tells its owners.
    world.isPublished = true;
    await runJob();

    expect(sentTo()).toEqual(["ana", "bo"]);
    expect(world.isPublicNoteTaken).toBe(true);
    expect(feedItems()).toHaveLength(1);
  });

  test("an episode with no owners: its Project Owners are told, and the feed says why", async () => {
    world.hasPublicNote = true;
    episodeService["findOwners"]!.mockResolvedValue([]);
    projectService["getOwners"]!.mockResolvedValue([CARA]);

    await runJob();

    expect(sentTo()).toEqual(["cara"]);
    // Not one of its owners: the email does not say they are.
    expect(sent()[0]!.emailEnvelope.vars["isOwner"]).toBeUndefined();
    expect(feedItems()).toEqual([
      expect.objectContaining({
        feedInfoInMarkdown: OwnerNotificationFeedText.notePosted({
          recordNoun: "incident episode",
          isProjectOwners: true,
          isPrivateNote: false,
        }),
        moreInformationInMarkdown: "- Owner cara\n",
      }),
    ]);
    expect(feedItems()[0]!.feedInfoInMarkdown).toContain("public note");
  });

  test("a note whose episode is gone is taken, and tells nobody", async () => {
    world.hasPublicNote = true;
    episodeService["findBy"]!.mockResolvedValue([]);
    episodeService["findOneById"]!.mockResolvedValue(null);

    await runJob();

    expect(sentTo()).toEqual([]);
    expect(world.isPublicNoteTaken).toBe(true);
    expect(feedItems()).toEqual([]);
  });
});

describe("a private note posted on an incident episode: told of as before", () => {
  test("the owners are sent the very notification they were sent before #12667", async () => {
    world.hasPrivateNote = true;
    episodeService["findOwners"]!.mockResolvedValue([ANA]);

    await runJob();

    const noteHtml: string = await Markdown.convertToHTML(
      PRIVATE_NOTE_TEXT,
      MarkdownContentType.Email,
    );

    expect(sent()).toEqual([
      {
        userId: ANA.id,
        projectId: PROJECT_ID,
        emailEnvelope: {
          templateType: EmailTemplateType.IncidentEpisodeOwnerNotePosted,
          vars: {
            episodeTitle: "Checkout is flapping",
            episodeNumber: "EPI-3",
            projectName: "Acme",
            currentState: "Active",
            note: noteHtml,
            episodeSeverity: "Major",
            episodeViewLink: EPISODE_LINK,
            isOwner: "true",
            isPrivateNote: "true",
          },
          subject: "[Update Incident Episode EPI-3] - Checkout is flapping",
          isSubjectLiteral: true,
        },
        smsMessage: {
          message: buildNotificationSms(
            "New note posted on incident episode EPI-3 (Checkout is flapping).",
          ),
        },
        callRequestMessage: {
          data: [
            {
              sayMessage:
                "This is a message from OneUptime. New note posted on incident episode EPI-3 (Checkout is flapping). To see the note, go to OneUptime Dashboard. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.",
            },
          ],
        },
        pushNotificationMessage: {
          generic: {
            title: "Incident Episode EPI-3 Note Posted: Checkout is flapping",
            body: "A new note has been posted on incident episode EPI-3 in Acme. Click to view details.",
            clickAction: EPISODE_LINK,
            tag: "incident-episode-note-posted",
            requireInteraction: true,
          },
        },
        whatsAppMessage: {
          fromTemplate: {
            eventType:
              NotificationSettingEventType.SEND_INCIDENT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION,
            templateVariables: {
              episode_title: "Checkout is flapping",
              episode_link: EPISODE_LINK,
              episode_number: "EPI-3",
            },
          },
        },
        incidentEpisodeId: EPISODE_ID,
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION,
      },
    ]);
    expect(feedItems()).toEqual([
      expect.objectContaining({
        feedInfoInMarkdown: "Owners were notified of the new private note.",
        moreInformationInMarkdown: "- Owner ana\n",
      }),
    ]);
    expect(deliveries.statusesOf(PRIVATE_NOTE_ID)).toEqual({
      ana: OwnerNotificationDeliveryStatus.Sent,
    });
    expect(
      deliveries.rows.map((row: { kind: OwnerNotificationKind }) => {
        return row.kind;
      }),
    ).toEqual([OwnerNotificationKind.IncidentEpisodeInternalNotePosted]);
  });

  test("taken by its own compare-and-set, never asking whether it is published", async () => {
    world.hasPrivateNote = true;

    await runJob();

    expect(
      privateNoteService["compareAndSetColumnsByIdWithoutHooks"],
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        id: PRIVATE_NOTE_ID,
        data: { isOwnerNotified: true },
        expectedData: { isOwnerNotified: false },
      }),
    );

    for (const page of privateNoteService["findBy"]!.mock.calls) {
      expect((page[0] as { query: JSONObject }).query).toEqual({
        isOwnerNotified: false,
      });
    }
  });
});

describe("a public note and a private note in one run", () => {
  test("each is told of once, in a notification of its own, and the two differ only in the note", async () => {
    world.hasPublicNote = true;
    world.hasPrivateNote = true;
    episodeService["findOwners"]!.mockResolvedValue([ANA]);

    await runJob();

    expect(sentTo()).toEqual(["ana", "ana"]);
    expect(deliveries.statusesOf(PUBLIC_NOTE_ID)).toEqual({
      ana: OwnerNotificationDeliveryStatus.Sent,
    });
    expect(deliveries.statusesOf(PRIVATE_NOTE_ID)).toEqual({
      ana: OwnerNotificationDeliveryStatus.Sent,
    });
    expect(
      feedItems().map((item: { feedInfoInMarkdown: string }): string => {
        return item.feedInfoInMarkdown;
      }),
    ).toEqual([
      "Owners were notified of the new public note.",
      "Owners were notified of the new private note.",
    ]);

    const [ofPublic, ofPrivate] = sent();
    const withoutTheNote: (each: Sent) => unknown = (each: Sent): unknown => {
      const vars: Dictionary<string | JSONObject> = {
        ...each.emailEnvelope.vars,
      };
      delete vars["note"];
      delete vars["isPrivateNote"];
      return { ...each, emailEnvelope: { ...each.emailEnvelope, vars } };
    };

    // The same subject, SMS, call, push and WhatsApp message.
    expect(withoutTheNote(ofPublic!)).toEqual(withoutTheNote(ofPrivate!));
    expect(ofPublic!.emailEnvelope.vars["isPrivateNote"]).toBeUndefined();
    expect(ofPrivate!.emailEnvelope.vars["isPrivateNote"]).toBe("true");

    // Both told of: the next run tells nobody again.
    await runJob();
    expect(sentTo()).toEqual(["ana", "ana"]);
  });
});
