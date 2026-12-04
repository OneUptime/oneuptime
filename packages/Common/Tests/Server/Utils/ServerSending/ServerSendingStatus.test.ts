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
 * CAN THIS SERVER SEND? THE ONE ANSWER ON THE SERVER (#6825).
 *
 * ServerSendingStatus reads the server's settings and what it remembers of
 * its own last sends from the GlobalConfig row, and writes down how the
 * senders' sends went - news only, decided again on a fresh read. The row is
 * stood in for here: findOneById answers what the test says, and every
 * write is caught.
 */

let storedConfig: Record<string, unknown> | null = null;
const findOneById: Mock = jest.fn();
const writeServerSendingHealth: Mock = jest.fn();
const forgetServerSendingHealthOf: Mock = jest.fn();
const probeCountBy: Mock = jest.fn();

jest.mock("../../../../Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: (...args: Array<unknown>): unknown => {
        return findOneById(...args);
      },
      writeServerSendingHealth: (...args: Array<unknown>): unknown => {
        return writeServerSendingHealth(...args);
      },
      forgetServerSendingHealthOf: (...args: Array<unknown>): unknown => {
        return forgetServerSendingHealthOf(...args);
      },
    },
  };
});

jest.mock("../../../../Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: {
      countBy: (...args: Array<unknown>): unknown => {
        return probeCountBy(...args);
      },
    },
  };
});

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

import ServerSendingStatus from "../../../../Server/Utils/ServerSending/ServerSendingStatus";
import ServerSendingOutcomes from "../../../../Server/Utils/ServerSending/ServerSendingOutcomes";
import ServerSendingSettings from "../../../../Server/Utils/ServerSending/ServerSendingSettings";
import { ServerCredentialsCheckResult } from "../../../../Types/ServerSending/ServerCredentialsCheck";
import GlobalConfig, {
  EmailServerType,
} from "../../../../Models/DatabaseModels/GlobalConfig";
import { ProbeConnectionStatus } from "../../../../Models/DatabaseModels/Probe";
import PositiveNumber from "../../../../Types/PositiveNumber";
import Phone from "../../../../Types/Phone";
import ServerSendingStatusUtil, {
  SERVER_SENDING_THROTTLE_SUSTAINED_MS,
  ServerChannelStatus,
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingFailureScope,
  ServerSendingHealth,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../../Types/ServerSending/ServerSendingStatus";

const EMAIL_SET_UP: Record<string, unknown> = {
  emailServerType: EmailServerType.Resend,
  resendApiKey: "re_key",
  resendFromEmail: "alerts@example.com",
};

// The server's own Twilio account, saved in the Admin Dashboard.
const TWILIO_SET_UP: Record<string, unknown> = {
  twilioAccountSID: "AC11111111111111111111111111111111",
  twilioAuthToken: "server-auth-token",
  twilioPrimaryPhoneNumber: new Phone("+14155550100"),
};

// The server's own Telegram bot.
const TELEGRAM_SET_UP: Record<string, unknown> = {
  telegramBotToken: "1234567890:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghi",
  telegramBotUsername: "oneuptime_bot",
};

function row(
  settings: Record<string, unknown>,
  health?: ServerSendingHealth,
): Record<string, unknown> {
  return { ...settings, serverSendingHealth: health };
}

beforeEach(() => {
  ServerSendingStatus.clearCache();
  storedConfig = null;
  findOneById.mockReset();
  writeServerSendingHealth.mockReset();
  forgetServerSendingHealthOf.mockReset();
  probeCountBy.mockReset();

  findOneById.mockImplementation(async (): Promise<unknown> => {
    return storedConfig ? { ...storedConfig } : null;
  });

  writeServerSendingHealth.mockImplementation(
    async (health: unknown): Promise<void> => {
      storedConfig = {
        ...(storedConfig || {}),
        serverSendingHealth: JSON.parse(JSON.stringify(health)),
      };
    },
  );
});

afterEach(() => {
  ServerSendingOutcomes.register(null);
  jest.useRealTimers();
});

describe("where each channel stands", () => {
  test("a fresh server: email, SMS and calls not set up; push untested", () => {
    const statuses: Array<ServerChannelStatus> =
      ServerSendingStatus.getStatusesFrom({} as GlobalConfig);

    expect(
      statuses.map((status: ServerChannelStatus): [string, string] => {
        return [status.channel, status.state];
      }),
    ).toEqual([
      [ServerSendingChannel.Email, ServerSendingState.NotSetUp],
      [ServerSendingChannel.SMS, ServerSendingState.NotSetUp],
      [ServerSendingChannel.Call, ServerSendingState.NotSetUp],
      [ServerSendingChannel.Push, ServerSendingState.Untested],
    ]);

    expect(statuses[0]!.setUpProblem).toBeTruthy();
  });

  test("set up and remembered: working, or failing since when and why", () => {
    const failing: ServerChannelStatus = ServerSendingStatus.getStatusFrom(
      row(EMAIL_SET_UP, {
        email: {
          lastSucceededAt: "2026-11-10T10:00:00.000Z",
          lastFailedAt: "2026-11-11T09:00:00.000Z",
          failingSince: "2026-11-11T08:00:00.000Z",
          lastFailure: "403 Forbidden",
        },
      }) as unknown as GlobalConfig,
      ServerSendingChannel.Email,
    );

    expect(failing).toMatchObject({
      state: ServerSendingState.Failing,
      hasWorked: true,
      failingSince: "2026-11-11T08:00:00.000Z",
      lastFailure: "403 Forbidden",
      setUpProblem: null,
    });

    expect(
      ServerSendingStatus.getStatusFrom(
        row(EMAIL_SET_UP, {
          email: {
            lastSucceededAt: "2026-11-11T09:00:00.000Z",
            lastFailedAt: null,
            failingSince: null,
            lastFailure: null,
          },
        }) as unknown as GlobalConfig,
        ServerSendingChannel.Email,
      ).state,
    ).toBe(ServerSendingState.Working);
  });

  test("what anybody's page may say about email", () => {
    expect(
      ServerSendingStatus.canSendEmailPubliclyFrom({} as GlobalConfig),
    ).toBe(false);
    expect(ServerSendingStatus.canSendEmailPubliclyFrom(null)).toBe(false);
    expect(
      ServerSendingStatus.canSendEmailPubliclyFrom(
        row(EMAIL_SET_UP) as unknown as GlobalConfig,
      ),
    ).toBe(true);
    // Set up, never worked, failing: cannot send yet.
    expect(
      ServerSendingStatus.canSendEmailPubliclyFrom(
        row(EMAIL_SET_UP, {
          email: {
            lastSucceededAt: null,
            lastFailedAt: "2026-11-11T09:00:00.000Z",
            failingSince: "2026-11-11T09:00:00.000Z",
            lastFailure: "refused",
          },
        }) as unknown as GlobalConfig,
      ),
    ).toBe(false);
    // Worked once, failing now: the public pages say nothing.
    expect(
      ServerSendingStatus.canSendEmailPubliclyFrom(
        row(EMAIL_SET_UP, {
          email: {
            lastSucceededAt: "2026-11-10T09:00:00.000Z",
            lastFailedAt: "2026-11-11T09:00:00.000Z",
            failingSince: "2026-11-11T09:00:00.000Z",
            lastFailure: "refused",
          },
        }) as unknown as GlobalConfig,
      ),
    ).toBe(true);
  });
});

describe("what the sign-in pages are refused on", () => {
  test("email read, and not set up", async () => {
    storedConfig = {};
    await expect(ServerSendingStatus.isEmailKnownNotSetUp()).resolves.toBe(
      true,
    );

    storedConfig = row(EMAIL_SET_UP);
    await expect(ServerSendingStatus.isEmailKnownNotSetUp()).resolves.toBe(
      false,
    );
  });

  test("a read that fails, or finds no row, refuses nothing: the request goes on as it always did", async () => {
    storedConfig = null;
    await expect(ServerSendingStatus.isEmailKnownNotSetUp()).resolves.toBe(
      false,
    );

    findOneById.mockRejectedValueOnce(new Error("database is down") as never);
    await expect(ServerSendingStatus.isEmailKnownNotSetUp()).resolves.toBe(
      false,
    );
  });

  test("reads the settings and the remembered sends, as root", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.isEmailKnownNotSetUp();

    const args: Record<string, any> = findOneById.mock.calls[0]![0] as Record<
      string,
      any
    >;

    expect(args["props"]).toEqual({ isRoot: true });
    expect(args["select"]["serverSendingHealth"]).toBe(true);
    expect(args["select"]["smtpHost"]).toBe(true);
    expect(args["select"]["resendApiKey"]).toBe(true);
  });
});

describe("what the senders' sends write down", () => {
  test("the first send that goes out is written; the next ones within the hour are not", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
    });

    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);

    const written: ServerSendingHealth = writeServerSendingHealth.mock
      .calls[0]![0] as ServerSendingHealth;

    expect(written.email?.lastSucceededAt).toBeTruthy();
    expect(written.email?.failingSince).toBeNull();

    for (let i: number = 0; i < 20; i++) {
      await ServerSendingStatus.recordOutcome({
        channel: ServerSendingChannel.Email,
        succeeded: true,
      });
    }

    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);
  });

  test("a failure after it is news at once, with why; the same failure again is not", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
    });
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: "535 Authentication failed",
    });
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: "535 Authentication failed",
    });

    expect(writeServerSendingHealth).toHaveBeenCalledTimes(2);

    const status: ServerChannelStatus = ServerSendingStatus.getStatusFrom(
      storedConfig as unknown as GlobalConfig,
      ServerSendingChannel.Email,
    );

    expect(status.state).toBe(ServerSendingState.Failing);
    expect(status.hasWorked).toBe(true);
    expect(status.lastFailure).toBe("535 Authentication failed");
  });

  test("a send that goes out after failures ends the streak at once", async () => {
    storedConfig = row(EMAIL_SET_UP, {
      email: {
        lastSucceededAt: null,
        lastFailedAt: new Date().toISOString(),
        failingSince: new Date().toISOString(),
        lastFailure: "refused",
      },
    });

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
    });

    expect(
      ServerSendingStatus.getStatusFrom(
        storedConfig as unknown as GlobalConfig,
        ServerSendingChannel.Email,
      ).state,
    ).toBe(ServerSendingState.Working);
  });

  test("news is decided again on a fresh read: another server's write is kept", async () => {
    storedConfig = row(EMAIL_SET_UP);

    // This server reads first: nothing remembered.
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.SMS,
      succeeded: true,
    });

    // Another server writes that email works.
    storedConfig = {
      ...storedConfig,
      serverSendingHealth: {
        ...(storedConfig["serverSendingHealth"] as ServerSendingHealth),
        email: {
          lastSucceededAt: new Date().toISOString(),
          lastFailedAt: null,
          failingSince: null,
          lastFailure: null,
        },
      },
    };

    // This server's cached copy knows nothing of email: a failure is news.
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: "timed out",
    });

    const health: ServerSendingHealth = ServerSendingStatusUtil.readHealth(
      storedConfig["serverSendingHealth"],
    );

    expect(health.sms?.lastSucceededAt).toBeTruthy();
    // The other server's success is kept: email has worked.
    expect(health.email?.lastSucceededAt).toBeTruthy();
    expect(health.email?.failingSince).toBeTruthy();
  });

  test("a send that is news on this server's copy but not on the fresh read writes nothing", async () => {
    const recent: string = new Date().toISOString();

    storedConfig = row(EMAIL_SET_UP);

    // Read and cached: nothing remembered.
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Call,
      succeeded: false,
      reason: "busy",
    });

    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);

    // Another server wrote email's success a moment ago.
    (storedConfig["serverSendingHealth"] as ServerSendingHealth).email = {
      lastSucceededAt: recent,
      lastFailedAt: null,
      failingSince: null,
      lastFailure: null,
    };

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
    });

    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);
  });

  test("the senders reach it only once the Notification service starts recording", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Email);
    expect(writeServerSendingHealth).not.toHaveBeenCalled();

    ServerSendingStatus.startRecordingOutcomes();
    expect(ServerSendingOutcomes.isRegistered()).toBe(true);

    await ServerSendingOutcomes.recordFailed(
      ServerSendingChannel.Email,
      "refused",
    );
    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);
  });

  test("a write that fails is never the send's failure", async () => {
    storedConfig = row(EMAIL_SET_UP);
    writeServerSendingHealth.mockRejectedValue(
      new Error("database is down") as never,
    );

    ServerSendingStatus.startRecordingOutcomes();

    await expect(
      ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Email),
    ).resolves.toBeUndefined();
  });
});

describe("saving a channel's settings", () => {
  test("starts it again at untested, and forgets this server's copy", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
    });
    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);

    await ServerSendingStatus.forgetChannels([ServerSendingChannel.Email]);

    expect(forgetServerSendingHealthOf).toHaveBeenCalledWith([
      ServerSendingChannel.Email,
    ]);

    // The cached copy is gone: the next send reads afresh.
    findOneById.mockClear();
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
    });
    expect(findOneById).toHaveBeenCalled();
  });
});

describe("GET /global-config/sending-status's answer", () => {
  test("every channel, and the global probes", async () => {
    storedConfig = row(EMAIL_SET_UP);

    probeCountBy.mockImplementation(
      async (args: unknown): Promise<PositiveNumber> => {
        const query: Record<string, unknown> = (
          args as { query: Record<string, unknown> }
        ).query;

        return new PositiveNumber(
          query["connectionStatus"] === ProbeConnectionStatus.Connected ? 0 : 2,
        );
      },
    );

    const answer: ServerSendingStatusAnswer =
      await ServerSendingStatus.getAnswer();

    expect(answer.channels).toHaveLength(4);
    expect(answer.globalProbes).toEqual({ total: 2, reporting: 0 });
    expect(
      ServerSendingStatusUtil.areGlobalProbesSilent(answer.globalProbes),
    ).toBe(true);

    for (const call of probeCountBy.mock.calls) {
      const args: Record<string, any> = call[0] as Record<string, any>;
      expect(args["query"]["isGlobalProbe"]).toBe(true);
      expect(args["props"]).toEqual({ isRoot: true });
    }
  });

  test("a server with no global probes says nothing about them", async () => {
    storedConfig = row(EMAIL_SET_UP);
    probeCountBy.mockResolvedValue(new PositiveNumber(0) as never);

    await expect(ServerSendingStatus.getGlobalProbesStatus()).resolves.toBe(
      null,
    );
    expect(probeCountBy).toHaveBeenCalledTimes(1);
  });
});

/*
 * THE ISSUE, END TO END ON THE SERVER (#9217).
 *
 * One user's unverified address, refused by an Amazon SES sandbox, raised
 * "Email is failing" for every admin; any admin's test email to another
 * address then took it down, though nothing was fixed. Now the refusal is
 * kept with that recipient and the banner never rises for it; a failure of
 * the server's own still raises it, and only an email that goes out
 * through the same settings again takes it down.
 */
describe("whose failure it is (#9217)", () => {
  const SANDBOX_REFUSAL: string =
    "Message failed: 554 Message rejected: Email address is not verified. The following identities failed the check in region AP-SOUTHEAST-1: new.user@example.com";

  function emailStatus(): ServerChannelStatus {
    return ServerSendingStatus.getStatusFrom(
      storedConfig as unknown as GlobalConfig,
      ServerSendingChannel.Email,
    );
  }

  test("one recipient refused: no banner, and the refusal is kept with the recipient", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
      recipient: "admin@example.com",
    });
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: SANDBOX_REFUSAL,
      scope: ServerSendingFailureScope.Recipient,
      recipient: "new.user@example.com",
    });

    const status: ServerChannelStatus = emailStatus();

    expect(status.state).toBe(ServerSendingState.Working);
    expect(status.failingSince).toBeNull();
    expect(ServerSendingStatusUtil.needsAttention(status)).toBe(false);
    expect(status.recipientRefusals).toEqual([
      expect.objectContaining({
        recipient: "new.user@example.com",
        reason: SANDBOX_REFUSAL,
      }),
    ]);

    // The banner, as the browser reads the answer.
    const answer: ServerSendingStatusAnswer | null =
      ServerSendingStatusUtil.parseAnswer(
        JSON.parse(JSON.stringify({ channels: [status], globalProbes: null })),
      );

    expect(
      ServerSendingStatusUtil.getChannel(answer!, ServerSendingChannel.Email)
        ?.state,
    ).toBe(ServerSendingState.Working);
  });

  test("an admin's test to another address leaves the refusal; a send to that recipient takes it off", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: SANDBOX_REFUSAL,
      scope: ServerSendingFailureScope.Recipient,
      recipient: "new.user@example.com",
    });
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
      recipient: "admin@example.com",
    });

    expect(emailStatus().recipientRefusals).toHaveLength(1);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
      recipient: "new.user@example.com",
    });

    expect(emailStatus().recipientRefusals).toBeUndefined();
  });

  test("a recipient's refusal with no recipient named writes nothing", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: "550 5.1.1 User unknown",
      scope: ServerSendingFailureScope.Recipient,
    });

    expect(writeServerSendingHealth).not.toHaveBeenCalled();
  });

  test("a failure of the server's still raises the banner, and an email that goes out takes it down", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: "535 5.7.8 Authentication failed",
      scope: ServerSendingFailureScope.Server,
      recipient: "new.user@example.com",
    });

    expect(emailStatus().state).toBe(ServerSendingState.Failing);
    expect(emailStatus().lastFailure).toBe("535 5.7.8 Authentication failed");
    // The server's failure is not one recipient's.
    expect(emailStatus().recipientRefusals).toBeUndefined();

    // A recipient's refusal meanwhile changes nothing of it.
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: false,
      reason: SANDBOX_REFUSAL,
      scope: ServerSendingFailureScope.Recipient,
      recipient: "new.user@example.com",
    });

    expect(emailStatus().state).toBe(ServerSendingState.Failing);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.Email,
      succeeded: true,
      recipient: "admin@example.com",
    });

    expect(emailStatus().state).toBe(ServerSendingState.Working);
  });

  test("a slow-down raises the banner only once it has lasted", async () => {
    jest.useFakeTimers({ now: new Date("2026-11-17T09:00:00.000Z") });
    storedConfig = row(EMAIL_SET_UP);

    const throttled: () => Promise<void> = async (): Promise<void> => {
      await ServerSendingStatus.recordOutcome({
        channel: ServerSendingChannel.Email,
        succeeded: false,
        reason: "454 Throttling failure: Maximum sending rate exceeded.",
        scope: ServerSendingFailureScope.Throttled,
        recipient: "new.user@example.com",
      });
    };

    await throttled();
    expect(emailStatus().state).not.toBe(ServerSendingState.Failing);

    jest.setSystemTime(new Date("2026-11-17T09:05:00.000Z"));
    ServerSendingStatus.clearCache();
    await throttled();
    expect(emailStatus().state).not.toBe(ServerSendingState.Failing);

    jest.setSystemTime(
      new Date(
        new Date("2026-11-17T09:00:00.000Z").getTime() +
          SERVER_SENDING_THROTTLE_SUSTAINED_MS,
      ),
    );
    ServerSendingStatus.clearCache();
    await throttled();

    expect(emailStatus().state).toBe(ServerSendingState.Failing);
    expect(emailStatus().failingSince).toBe("2026-11-17T09:00:00.000Z");
  });
});

describe("one recipient's refusal of SMS, calls or Telegram (#12941)", () => {
  const STOP_REASON: string =
    "Twilio error 21610: The recipient replied STOP, so Twilio no longer sends them SMS from this number.";

  function smsStatus(): ServerChannelStatus {
    return ServerSendingStatus.getStatusFrom(
      storedConfig as unknown as GlobalConfig,
      ServerSendingChannel.SMS,
    );
  }

  test("an SMS refused with 21610 leaves SMS working, and the number is listed under the recipient refusals", async () => {
    storedConfig = row(TWILIO_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.SMS,
      succeeded: true,
      recipient: "+15555550100",
    });
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.SMS,
      succeeded: false,
      reason: STOP_REASON,
      scope: ServerSendingFailureScope.Recipient,
      recipient: "+15555550123",
    });

    const status: ServerChannelStatus = smsStatus();

    expect(status.state).toBe(ServerSendingState.Working);
    expect(status.failingSince).toBeNull();
    // What each project is told: the server can send SMS (ProjectCanSend, WhoIsTold).
    expect(ServerSendingStatusUtil.canSendNow(status)).toBe(true);
    expect(status.recipientRefusals).toEqual([
      expect.objectContaining({
        recipient: "+15555550123",
        reason: STOP_REASON,
      }),
    ]);

    // An SMS to that number that goes out takes it off.
    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.SMS,
      succeeded: true,
      recipient: "+15555550123",
    });

    expect(smsStatus().recipientRefusals).toBeUndefined();
  });

  test("an SMS refused with 20003 still puts SMS in Failing", async () => {
    storedConfig = row(TWILIO_SET_UP);

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.SMS,
      succeeded: false,
      reason: "Authenticate (Twilio error 20003)",
      scope: ServerSendingFailureScope.Server,
    });

    expect(smsStatus().state).toBe(ServerSendingState.Failing);
    expect(smsStatus().lastFailure).toBe("Authenticate (Twilio error 20003)");
    expect(ServerSendingStatusUtil.canSendNow(smsStatus())).toBe(false);
  });

  test("a Telegram chat that blocked the bot leaves Telegram working; a bot token refused puts it in Failing", async () => {
    storedConfig = row(TELEGRAM_SET_UP);

    const telegram: () => string = (): string => {
      return ServerSendingStatus.getExtendedChannelStatusFrom(
        storedConfig as unknown as GlobalConfig,
        ServerExtendedSendingChannel.Telegram,
      ).state;
    };

    await ServerSendingStatus.recordOutcome({
      channel: ServerExtendedSendingChannel.Telegram,
      succeeded: true,
    });
    await ServerSendingStatus.recordOutcome({
      channel: ServerExtendedSendingChannel.Telegram,
      succeeded: false,
      reason: "Forbidden: bot was blocked by the user",
      scope: ServerSendingFailureScope.Recipient,
      recipient: "123456789",
    });

    expect(telegram()).toBe(ServerSendingState.Working);

    await ServerSendingStatus.recordOutcome({
      channel: ServerExtendedSendingChannel.Telegram,
      succeeded: false,
      reason: "Unauthorized",
      scope: ServerSendingFailureScope.Server,
    });

    expect(telegram()).toBe(ServerSendingState.Failing);
  });
});

/*
 * #12949: what a check of the credentials found, written on the channels
 * it speaks for, read fresh - and not on settings that changed while it
 * ran, which it says nothing of.
 */
describe("a check of the credentials, without sending", () => {
  const NOW: Date = new Date("2026-12-04T08:00:00.000Z");
  const REFUSED: string =
    "Twilio error 20003: Twilio did not accept the account's credentials.";

  function statusOf(channel: ServerSendingChannel): ServerChannelStatus {
    return ServerSendingStatus.getStatusFrom(
      storedConfig as unknown as GlobalConfig,
      channel,
    );
  }

  function fingerprintOf(channel: ServerSendingChannel): string | null {
    return (
      ServerSendingSettings.getFingerprints(
        channel,
        storedConfig as unknown as GlobalConfig,
      )?.current || null
    );
  }

  test("refused: SMS and calls, which share the Twilio account, both fail, in Twilio's words, since the check", async () => {
    storedConfig = row(TWILIO_SET_UP);

    await ServerSendingStatus.recordCredentialsCheck({
      channels: [
        {
          channel: ServerSendingChannel.SMS,
          fingerprint: fingerprintOf(ServerSendingChannel.SMS),
        },
        {
          channel: ServerSendingChannel.Call,
          fingerprint: fingerprintOf(ServerSendingChannel.Call),
        },
      ],
      outcome: {
        result: ServerCredentialsCheckResult.Refused,
        reason: REFUSED,
      },
      now: NOW,
    });

    expect(writeServerSendingHealth).toHaveBeenCalledTimes(1);

    for (const channel of [
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
    ]) {
      expect(statusOf(channel)).toMatchObject({
        state: ServerSendingState.Failing,
        hasWorked: false,
        failingSince: NOW.toISOString(),
        lastFailure: REFUSED,
        credentialsCheckedAt: NOW.toISOString(),
        isCredentialsRefused: true,
      });
    }

    // Email, not checked, is as it was.
    expect(statusOf(ServerSendingChannel.Email).credentialsCheckedAt).toBe(
      undefined,
    );
  });

  test("a send that goes out afterwards ends the refusal at once", async () => {
    storedConfig = row(TWILIO_SET_UP);

    await ServerSendingStatus.recordCredentialsCheck({
      channels: [
        {
          channel: ServerSendingChannel.SMS,
          fingerprint: fingerprintOf(ServerSendingChannel.SMS),
        },
      ],
      outcome: {
        result: ServerCredentialsCheckResult.Refused,
        reason: REFUSED,
      },
      now: NOW,
    });

    await ServerSendingStatus.recordOutcome({
      channel: ServerSendingChannel.SMS,
      succeeded: true,
    });

    expect(statusOf(ServerSendingChannel.SMS).state).toBe(
      ServerSendingState.Working,
    );
    expect(statusOf(ServerSendingChannel.SMS).isCredentialsRefused).toBe(
      undefined,
    );
  });

  test("taken: an untested channel stays untested, and says when its credentials were checked", async () => {
    storedConfig = row(EMAIL_SET_UP);

    await ServerSendingStatus.recordCredentialsCheck({
      channels: [
        {
          channel: ServerSendingChannel.Email,
          fingerprint: fingerprintOf(ServerSendingChannel.Email),
        },
      ],
      outcome: { result: ServerCredentialsCheckResult.Accepted },
      now: NOW,
    });

    expect(statusOf(ServerSendingChannel.Email)).toMatchObject({
      state: ServerSendingState.Untested,
      hasWorked: false,
      credentialsCheckedAt: NOW.toISOString(),
    });
  });

  test("settings that changed while the check ran: nothing is written", async () => {
    storedConfig = row(TWILIO_SET_UP);

    await ServerSendingStatus.recordCredentialsCheck({
      channels: [
        {
          channel: ServerSendingChannel.SMS,
          fingerprint: "the settings before they were saved",
        },
      ],
      outcome: {
        result: ServerCredentialsCheckResult.Refused,
        reason: REFUSED,
      },
      now: NOW,
    });

    expect(writeServerSendingHealth).not.toHaveBeenCalled();
    expect(statusOf(ServerSendingChannel.SMS).state).toBe(
      ServerSendingState.Untested,
    );
  });

  test("Telegram, refused: failing, and when it was checked", async () => {
    storedConfig = row(TELEGRAM_SET_UP);

    await ServerSendingStatus.recordCredentialsCheck({
      channels: [
        { channel: ServerExtendedSendingChannel.Telegram, fingerprint: null },
      ],
      outcome: {
        result: ServerCredentialsCheckResult.Refused,
        reason:
          "Telegram did not accept the bot token (HTTP 401: Unauthorized).",
      },
      now: NOW,
    });

    expect(
      ServerSendingStatus.getExtendedChannelStatusFrom(
        storedConfig as unknown as GlobalConfig,
        ServerExtendedSendingChannel.Telegram,
      ),
    ).toMatchObject({
      state: ServerSendingState.Failing,
      failingSince: NOW.toISOString(),
      lastFailure:
        "Telegram did not accept the bot token (HTTP 401: Unauthorized).",
      credentialsCheckedAt: NOW.toISOString(),
      credentialsUnchecked: null,
      isCredentialsRefused: true,
    });
  });
});
