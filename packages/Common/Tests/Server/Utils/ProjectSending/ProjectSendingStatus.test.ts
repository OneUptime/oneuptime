import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * WHAT A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER TAUGHT, WRITTEN ON IT,
 * AND ITS OWNERS TOLD ONCE (#12937).
 *
 * ProjectSendingStatus writes how each send through a project's own config
 * went on that config, news only, and emails the project's owners the
 * first time it fails - once per time it fails, whichever server sees it
 * first. The configs and the project are stood in for: every read answers
 * what the test stored, every write is kept.
 */

interface StoredConfig {
  id: string;
  projectId: string;
  name: string;
  usedFor?: string | undefined;
  sendingHealth?: Record<string, unknown> | null | undefined;
  failingNoticeSentToOwners: boolean;
}

const twilioConfigs: Map<string, StoredConfig> = new Map<
  string,
  StoredConfig
>();
const smtpConfigs: Map<string, StoredConfig> = new Map<string, StoredConfig>();
const reads: Array<string> = [];
const writes: Array<{ table: string; id: string; data: unknown }> = [];
const sendEmailToProjectOwners: Mock = jest.fn();
const database: { isDown: boolean } = { isDown: false };

const clone: <T>(value: T) => T = <T>(value: T): T => {
  return value === undefined ? value : JSON.parse(JSON.stringify(value));
};

const configService: (
  table: string,
  rows: Map<string, StoredConfig>,
) => Record<string, unknown> = (
  table: string,
  rows: Map<string, StoredConfig>,
): Record<string, unknown> => {
  return {
    findOneBy: async (findBy: {
      query: { _id: { toString: () => string }; projectId: unknown };
    }): Promise<unknown> => {
      reads.push(table);

      if (database.isDown) {
        throw new Error("Postgres is away");
      }

      const row: StoredConfig | undefined = rows.get(
        findBy.query._id.toString(),
      );

      if (!row || row.projectId !== String(findBy.query.projectId)) {
        return null;
      }

      return {
        id: row.id,
        name: row.name,
        usedFor: row.usedFor,
        sendingHealth: clone(row.sendingHealth),
        failingNoticeSentToOwners: row.failingNoticeSentToOwners,
      };
    },
    updateColumnsByIdWithoutHooks: async (data: {
      id: { toString: () => string };
      data: Record<string, unknown>;
    }): Promise<void> => {
      writes.push({ table: table, id: data.id.toString(), data: data.data });
      Object.assign(rows.get(data.id.toString())!, clone(data.data));
    },
    compareAndSetColumnsByIdWithoutHooks: async (data: {
      id: { toString: () => string };
      data: Record<string, unknown>;
      expectedData: Record<string, unknown>;
    }): Promise<boolean> => {
      const row: StoredConfig = rows.get(data.id.toString())!;

      if (
        row.failingNoticeSentToOwners !==
        data.expectedData["failingNoticeSentToOwners"]
      ) {
        return false;
      }

      Object.assign(row, clone(data.data));
      return true;
    },
  };
};

jest.mock("../../../../Server/Services/ProjectCallSMSConfigService", () => {
  return {
    __esModule: true,
    default: configService("twilio", twilioConfigs),
  };
});

jest.mock("../../../../Server/Services/ProjectSmtpConfigService", () => {
  return {
    __esModule: true,
    default: configService("smtp", smtpConfigs),
  };
});

jest.mock("../../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: async (): Promise<unknown> => {
        return { name: "Acme <Production>" };
      },
      sendEmailToProjectOwners: (...args: Array<unknown>): unknown => {
        return sendEmailToProjectOwners(...args);
      },
    },
  };
});

jest.mock(
  "../../../../Server/Utils/ProjectNotificationChannelOwnerNotice",
  () => {
    return {
      __esModule: true,
      default: {
        getSettingsLink: (projectId: { toString: () => string }): unknown => {
          return {
            toString: (): string => {
              return `https://oneuptime.example.com/dashboard/${projectId.toString()}/settings/notification-settings`;
            },
          };
        },
      },
    };
  },
);

jest.mock("../../../../Server/Utils/Logger", () => {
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

import ProjectSendingStatus from "../../../../Server/Utils/ProjectSending/ProjectSendingStatus";
import ProjectSendingOutcomes, {
  ProjectSenderType,
  ProjectSendingRecord,
} from "../../../../Server/Utils/ProjectSending/ProjectSendingOutcomes";
import ProjectSenderFailingOwnerNotice, {
  SMTP_CONFIG_TABLE_ANCHOR,
  TWILIO_CONFIG_TABLE_ANCHOR,
} from "../../../../Server/Utils/ProjectSending/ProjectSenderFailingOwnerNotice";
import TwilioConfig from "../../../../Types/CallAndSMS/TwilioConfig";
import ObjectID from "../../../../Types/ObjectID";
import Phone from "../../../../Types/Phone";
import ProjectSendingHealthUtil, {
  ProjectSendingPart,
  ProjectTwilioFailing,
  SMTP_CONFIG_SENDING_PARTS,
  TWILIO_CONFIG_SENDING_PARTS,
} from "../../../../Types/ProjectSending/ProjectSendingHealth";
import {
  ServerSendingFailureScope,
  ServerSendingState,
} from "../../../../Types/ServerSending/ServerSendingStatus";
import { TwilioMessageKind } from "../../../../Utils/Project/TwilioAccount";

const PROJECT: ObjectID = new ObjectID("12937000-0000-4000-8000-0000000000a1");
const OTHER_PROJECT: ObjectID = new ObjectID(
  "12937000-0000-4000-8000-0000000000b2",
);
const TWILIO_CONFIG: string = "12937000-0000-4000-8000-000000000001";
const SMTP_CONFIG: string = "12937000-0000-4000-8000-000000000002";

const twilioConfig: TwilioConfig = {
  accountSid: "AC00000000000000000000000000000001",
  authToken: "rotated-token",
  primaryPhoneNumber: new Phone("+14155550100"),
  secondaryPhoneNumbers: [],
  projectCallSmsConfigId: new ObjectID(TWILIO_CONFIG),
};

// What the Twilio client throws for credentials it does not accept.
const authenticateRefusal: () => Error = (): Error => {
  const error: Error & { status?: number; code?: number } = new Error(
    "Authenticate",
  );
  error.status = 401;
  error.code = 20003;
  return error;
};

const smsRecord: (succeeded: boolean) => ProjectSendingRecord = (
  succeeded: boolean,
): ProjectSendingRecord => {
  return {
    projectId: PROJECT,
    senderType: ProjectSenderType.TwilioConfig,
    senderId: new ObjectID(TWILIO_CONFIG),
    outcome: succeeded
      ? { kind: ProjectSendingPart.SMS, succeeded: true }
      : {
          kind: ProjectSendingPart.SMS,
          succeeded: false,
          reason: "Authenticate",
          errorCode: "20003",
          scope: ServerSendingFailureScope.Server,
          isAccountWide: true,
        },
  };
};

const twilioRow: () => StoredConfig = (): StoredConfig => {
  return twilioConfigs.get(TWILIO_CONFIG)!;
};

const twilioState: () => ServerSendingState = (): ServerSendingState => {
  return ProjectSendingHealthUtil.getStatus(
    ProjectSendingHealthUtil.readHealth(twilioRow().sendingHealth),
    TWILIO_CONFIG_SENDING_PARTS,
  ).state;
};

beforeEach(() => {
  ProjectSendingStatus.clearCache();
  database.isDown = false;
  twilioConfigs.clear();
  smtpConfigs.clear();
  reads.length = 0;
  writes.length = 0;
  sendEmailToProjectOwners.mockReset();
  sendEmailToProjectOwners.mockImplementation(async (): Promise<void> => {});

  twilioConfigs.set(TWILIO_CONFIG, {
    id: TWILIO_CONFIG,
    projectId: PROJECT.toString(),
    name: "On-call <Twilio>",
    sendingHealth: null,
    failingNoticeSentToOwners: false,
  });

  smtpConfigs.set(SMTP_CONFIG, {
    id: SMTP_CONFIG,
    projectId: PROJECT.toString(),
    name: "Status page mail",
    sendingHealth: null,
    failingNoticeSentToOwners: false,
  });
});

afterEach(() => {
  ProjectSendingOutcomes.register(null);
});

describe("a project's Twilio config whose auth token is wrong", () => {
  test("the first failing on-call SMS marks it failing with Twilio's 20003 words, and its owners get one email", async () => {
    ProjectSendingStatus.startRecordingOutcomes();

    // As SmsService tells it, from what the Twilio client threw.
    await ProjectSendingOutcomes.recordTwilioFailed({
      projectId: PROJECT,
      config: twilioConfig,
      kind: TwilioMessageKind.SMS,
      error: authenticateRefusal(),
      reason: "Authenticate",
    });

    expect(twilioState()).toBe(ServerSendingState.Failing);
    expect(twilioRow().sendingHealth).toMatchObject({
      account: { lastFailure: "Authenticate", errorCode: "20003" },
    });
    expect(twilioRow().failingNoticeSentToOwners).toBe(true);

    expect(sendEmailToProjectOwners).toHaveBeenCalledTimes(1);

    const [projectId, subject, html] = sendEmailToProjectOwners.mock
      .calls[0] as [ObjectID, string, string];

    expect(projectId.toString()).toBe(PROJECT.toString());
    expect(subject).toBe(
      "Twilio config On-call <Twilio> isn't sending for Acme <Production>",
    );
    // OneUptime's words first, Twilio's after, every name escaped.
    expect(html).toContain(
      "SMS and phone calls through the Twilio config On-call &lt;Twilio&gt; of Acme &lt;Production&gt; have failed since 20",
    );
    expect(html).toContain(
      "Twilio did not accept the account&#39;s credentials",
    );
    expect(html).toContain("Twilio said: Authenticate (Twilio error 20003)");
    expect(html).toContain(
      "Project Settings &gt; Notifications &gt; Notification Channels &gt; More settings &gt; Twilio Config",
    );
    expect(html).toContain(
      `/settings/notification-settings#${TWILIO_CONFIG_TABLE_ANCHOR}"`,
    );
    expect(html).not.toContain("<Twilio>");
    expect(html.indexOf("have failed since")).toBeLessThan(
      html.indexOf("Twilio said:"),
    );
  });

  test("failing again - from this server or another - emails nobody again, and writes at most once an hour", async () => {
    await ProjectSendingStatus.recordOutcome(smsRecord(false));
    const writesAfterFirst: number = writes.length;

    await ProjectSendingStatus.recordOutcome(smsRecord(false));

    // Another server, with nothing cached.
    ProjectSendingStatus.clearCache();
    await ProjectSendingStatus.recordOutcome(smsRecord(false));

    expect(writes.length).toBe(writesAfterFirst);
    expect(sendEmailToProjectOwners).toHaveBeenCalledTimes(1);
  });

  test("two servers that see it fail at once email the owners once", async () => {
    await Promise.all([
      ProjectSendingStatus.recordOutcome(smsRecord(false)),
      ProjectSendingStatus.recordOutcome(smsRecord(false)),
    ]);

    expect(sendEmailToProjectOwners).toHaveBeenCalledTimes(1);
  });

  test("a successful send clears it, and the next time it fails its owners are told anew", async () => {
    await ProjectSendingStatus.recordOutcome(smsRecord(false));
    await ProjectSendingStatus.recordOutcome(smsRecord(true));

    expect(twilioState()).toBe(ServerSendingState.Working);
    expect(twilioRow().failingNoticeSentToOwners).toBe(false);

    await ProjectSendingStatus.recordOutcome(smsRecord(false));

    expect(twilioState()).toBe(ServerSendingState.Failing);
    expect(sendEmailToProjectOwners).toHaveBeenCalledTimes(2);
  });

  test("one request Twilio never answered marks nothing failing and tells nobody; failing again 15 minutes on, it fails", async () => {
    const timeout: () => Error = (): Error => {
      return Object.assign(new Error("connect ETIMEDOUT 3.0.0.1:443"), {
        code: "ETIMEDOUT",
      });
    };

    ProjectSendingStatus.startRecordingOutcomes();

    await ProjectSendingOutcomes.recordTwilioFailed({
      projectId: PROJECT,
      config: twilioConfig,
      kind: TwilioMessageKind.SMS,
      error: timeout(),
      reason: "connect ETIMEDOUT 3.0.0.1:443",
    });

    expect(twilioState()).toBe(ServerSendingState.Untested);
    expect(sendEmailToProjectOwners).not.toHaveBeenCalled();

    // Still no answer a quarter of an hour later: the config's problem now.
    const quarterHourLater: Date = new Date(Date.now() + 15 * 60 * 1000 + 1);
    jest.useFakeTimers({
      now: quarterHourLater,
      doNotFake: [
        "nextTick",
        "queueMicrotask",
        "setImmediate",
        "clearImmediate",
        "setTimeout",
        "clearTimeout",
        "setInterval",
        "clearInterval",
      ],
    });

    try {
      ProjectSendingStatus.clearCache();

      await ProjectSendingOutcomes.recordTwilioFailed({
        projectId: PROJECT,
        config: twilioConfig,
        kind: TwilioMessageKind.SMS,
        error: timeout(),
        reason: "connect ETIMEDOUT 3.0.0.1:443",
      });
    } finally {
      jest.useRealTimers();
    }

    expect(twilioState()).toBe(ServerSendingState.Failing);
    expect(sendEmailToProjectOwners).toHaveBeenCalledTimes(1);
  });

  test("a refusal of one number (21211) writes nothing and tells nobody", async () => {
    const badNumber: Error & { status?: number; code?: number } = new Error(
      "The 'To' number +15005550001 is not a valid phone number.",
    );
    badNumber.status = 400;
    badNumber.code = 21211;

    ProjectSendingStatus.startRecordingOutcomes();

    await ProjectSendingOutcomes.recordTwilioFailed({
      projectId: PROJECT,
      config: twilioConfig,
      kind: TwilioMessageKind.SMS,
      error: badNumber,
      reason: badNumber.message,
    });

    expect(writes).toEqual([]);
    expect(twilioState()).toBe(ServerSendingState.Untested);
    expect(sendEmailToProjectOwners).not.toHaveBeenCalled();
  });

  test("a config id of another project's names nothing: nothing is written on it", async () => {
    await ProjectSendingStatus.recordOutcome({
      ...smsRecord(false),
      projectId: OTHER_PROJECT,
    });

    expect(writes).toEqual([]);
    expect(sendEmailToProjectOwners).not.toHaveBeenCalled();
  });

  test("a config that sends a thousand SMS is read about once a minute, and written once", async () => {
    for (let i: number = 0; i < 1000; i++) {
      await ProjectSendingStatus.recordOutcome(smsRecord(true));
    }

    expect(reads.length).toBeLessThanOrEqual(2);
    expect(writes.length).toBe(1);
  });

  test("an email that cannot go to the owners never fails the send: the row still says it", async () => {
    sendEmailToProjectOwners.mockImplementation(async (): Promise<void> => {
      throw new Error("The server's own email is down");
    });

    await expect(
      ProjectSendingStatus.recordOutcome(smsRecord(false)),
    ).resolves.toBeUndefined();
    expect(twilioState()).toBe(ServerSendingState.Failing);
  });

  test("a database that cannot be read never fails the send", async () => {
    database.isDown = true;
    ProjectSendingStatus.startRecordingOutcomes();

    await expect(
      ProjectSendingOutcomes.recordTwilioSucceeded({
        projectId: PROJECT,
        config: twilioConfig,
        kind: TwilioMessageKind.Call,
      }),
    ).resolves.toBeUndefined();
    expect(reads).toEqual(["twilio"]);
    expect(writes).toEqual([]);
  });
});

describe("the server's own Twilio account", () => {
  test("is never written on a project's config, nor is a send that belongs to no project", async () => {
    ProjectSendingStatus.startRecordingOutcomes();

    await ProjectSendingOutcomes.recordTwilioFailed({
      projectId: PROJECT,
      config: { ...twilioConfig, projectCallSmsConfigId: undefined },
      kind: TwilioMessageKind.SMS,
      error: authenticateRefusal(),
      reason: "Authenticate",
    });
    await ProjectSendingOutcomes.recordTwilioFailed({
      projectId: undefined,
      config: twilioConfig,
      kind: TwilioMessageKind.SMS,
      error: authenticateRefusal(),
      reason: "Authenticate",
    });
    await ProjectSendingOutcomes.recordTwilioFailed({
      projectId: PROJECT,
      config: undefined,
      kind: TwilioMessageKind.Call,
      error: authenticateRefusal(),
      reason: "Authenticate",
    });

    expect(reads).toEqual([]);
    expect(writes).toEqual([]);
  });
});

describe("a project's mail server", () => {
  test("refusing its password marks it failing in the mail server's words, and its owners are told once", async () => {
    ProjectSendingStatus.startRecordingOutcomes();

    for (let i: number = 0; i < 3; i++) {
      await ProjectSendingOutcomes.recordEmailFailed({
        projectId: PROJECT,
        smtpConfigId: new ObjectID(SMTP_CONFIG),
        reason: "535 5.7.8 Authentication credentials invalid",
        scope: ServerSendingFailureScope.Server,
      });
    }

    const row: StoredConfig = smtpConfigs.get(SMTP_CONFIG)!;

    expect(
      ProjectSendingHealthUtil.getStatus(
        ProjectSendingHealthUtil.readHealth(row.sendingHealth),
        SMTP_CONFIG_SENDING_PARTS,
      ),
    ).toMatchObject({
      state: ServerSendingState.Failing,
      lastFailure: "535 5.7.8 Authentication credentials invalid",
    });
    expect(sendEmailToProjectOwners).toHaveBeenCalledTimes(1);

    const [, subject, html] = sendEmailToProjectOwners.mock.calls[0] as [
      ObjectID,
      string,
      string,
    ];

    expect(subject).toBe(
      "SMTP config Status page mail isn't sending for Acme <Production>",
    );
    expect(html).toContain(
      "The mail server said: 535 5.7.8 Authentication credentials invalid",
    );
    expect(html).toContain(`#${SMTP_CONFIG_TABLE_ANCHOR}"`);
  });

  test("an address that does not exist is that email's, never the mail server's", async () => {
    ProjectSendingStatus.startRecordingOutcomes();

    await ProjectSendingOutcomes.recordEmailFailed({
      projectId: PROJECT,
      smtpConfigId: new ObjectID(SMTP_CONFIG),
      reason: "550 5.1.1 No such user",
      scope: ServerSendingFailureScope.Recipient,
    });

    expect(writes).toEqual([]);
    expect(sendEmailToProjectOwners).not.toHaveBeenCalled();
  });
});

describe("what the owners' email says", () => {
  test("names what of a Twilio config fails: SMS alone, or calls alone", () => {
    const sms: string = ProjectSenderFailingOwnerNotice.getTwilioEmail({
      projectId: PROJECT,
      projectName: "Acme",
      configName: "Texts",
      failing: ProjectTwilioFailing.Sms,
      failingSince: "2026-12-04T09:00:00.000Z",
      lastFailure: "'From' number is not a valid message-capable Twilio number",
      errorCode: "21606",
    }).html;

    expect(sms).toContain(
      "SMS through the Twilio config Texts of Acme have failed since 2026-12-04 09:00 UTC",
    );

    const calls: string = ProjectSenderFailingOwnerNotice.getTwilioEmail({
      projectId: PROJECT,
      projectName: "Acme",
      configName: "Calls",
      failing: ProjectTwilioFailing.Calls,
      failingSince: "2026-12-04T09:00:00.000Z",
      lastFailure: null,
      errorCode: null,
    }).html;

    expect(calls).toContain("Phone calls through the Twilio config Calls");
    expect(calls).not.toContain("said:");
  });
});
