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
 * WHAT CARRIERS AND PUSH SERVICES SAID, WRITTEN DOWN (#12936).
 *
 * The senders tell ServerSendingOutcomes what was said of the server's
 * messages after the provider took them, and ServerSendingStatus writes it
 * on the GlobalConfig row - stood in for here: findOneById answers what the
 * test says, and every write is caught.
 */

let storedConfig: Record<string, unknown> | null = null;
const findOneById: Mock = jest.fn();
const writeServerSendingHealth: Mock = jest.fn();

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
      forgetServerSendingHealthOf: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: { countBy: jest.fn() },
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
import ServerDeliveryOutcome from "../../../../Server/Utils/ServerSending/ServerDeliveryOutcome";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Phone from "../../../../Types/Phone";
import TwilioSendFailure from "../../../../Types/CallAndSMS/TwilioSendFailure";
import { ServerDeliveryFailureKind } from "../../../../Types/ServerSending/ServerDeliveryHealth";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../../Types/ServerSending/ServerSendingStatus";

// The server's own Twilio account, saved in the Admin Dashboard.
const TWILIO_SET_UP: Record<string, unknown> = {
  twilioAccountSID: "AC11111111111111111111111111111111",
  twilioAuthToken: "server-auth-token",
  twilioPrimaryPhoneNumber: new Phone("+14155550100"),
};

const FROM: string = "+14155550100";

const START: number = Date.UTC(2026, 11, 4, 9, 0, 0);

function minutes(count: number): void {
  jest.setSystemTime(START + count * 60 * 1000);
}

function smsStatus(): ServerChannelStatus {
  return ServerSendingStatus.getStatusFrom(
    storedConfig as unknown as GlobalConfig,
    ServerSendingChannel.SMS,
  );
}

function pushStatus(): ServerChannelStatus {
  return ServerSendingStatus.getStatusFrom(
    storedConfig as unknown as GlobalConfig,
    ServerSendingChannel.Push,
  );
}

async function undelivered(to: string, code: number = 30034): Promise<void> {
  await ServerSendingOutcomes.recordNotDelivered(
    ServerSendingChannel.SMS,
    TwilioSendFailure.describeCode({ code: code }),
    {
      kind: TwilioSendFailure.getDeliveryKind(code),
      path: FROM,
      recipient: to,
    },
  );
}

beforeEach(() => {
  jest.useFakeTimers({ doNotFake: ["nextTick", "setImmediate"] });
  minutes(0);

  ServerSendingStatus.clearCache();
  ServerSendingStatus.startRecordingOutcomes();
  storedConfig = { ...TWILIO_SET_UP };
  findOneById.mockReset();
  writeServerSendingHealth.mockReset();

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

describe("SMS the carriers refused after Twilio took them", () => {
  test("five ending undelivered with 30034 within the hour put SMS in Failing, saying what 30034 means", async () => {
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.SMS);

    for (let i: number = 0; i < 4; i++) {
      minutes(1 + i);
      await undelivered(`+1555555010${i}`);
      expect(smsStatus().state).toBe(ServerSendingState.Working);
    }

    minutes(5);
    await undelivered("+15555550104");

    expect(smsStatus()).toMatchObject({
      state: ServerSendingState.Failing,
      failingSince: new Date(START + 60 * 1000).toISOString(),
      lastFailure:
        "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
      isUndelivered: true,
    });
  });

  test("while every SMS ends undelivered, pages Twilio accepts neither bring SMS back nor move since when it fails", async () => {
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.SMS);

    for (let i: number = 0; i < 5; i++) {
      minutes(1 + i);
      await undelivered(`+1555555010${i}`);
    }

    const since: string | null = smsStatus().failingSince;

    for (let i: number = 0; i < 3; i++) {
      minutes(10 + i * 70);
      // Each new page, accepted by Twilio, then refused by the carriers.
      await ServerSendingOutcomes.recordSucceeded(
        ServerSendingChannel.SMS,
        "+15555550199",
      );
      await undelivered("+15555550199");

      expect(smsStatus().state).toBe(ServerSendingState.Failing);
      expect(smsStatus().failingSince).toBe(since);
    }
  });

  test("after a failing episode, an SMS delivered brings SMS back to Working", async () => {
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.SMS);

    for (let i: number = 0; i < 5; i++) {
      minutes(1 + i);
      await undelivered(`+1555555010${i}`);
    }

    minutes(30);
    await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.SMS, {
      path: FROM,
      recipient: "+15555550100",
    });

    expect(smsStatus().state).toBe(ServerSendingState.Working);
    expect(smsStatus().failingSince).toBeNull();
    expect(smsStatus().isUndelivered).toBeUndefined();
  });

  test("refused by US carriers for A2P 10DLC: an SMS delivered from the same number to a UK phone leaves SMS failing, one to a US phone ends it (#13031)", async () => {
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.SMS);

    for (let i: number = 0; i < 5; i++) {
      minutes(1 + i);
      await ServerSendingOutcomes.recordNotDelivered(
        ServerSendingChannel.SMS,
        TwilioSendFailure.describeCode({ code: 30034 }),
        {
          kind: ServerDeliveryFailureKind.Sender,
          path: FROM,
          destination: "+1",
          recipient: `+1555555010${i}`,
        },
      );
    }

    expect(smsStatus().state).toBe(ServerSendingState.Failing);

    minutes(20);
    await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.SMS, {
      path: FROM,
      destination: "+44",
      recipient: "+447700900100",
    });

    expect(smsStatus().state).toBe(ServerSendingState.Failing);
    expect(smsStatus().failingSince).toBe(
      new Date(START + 60 * 1000).toISOString(),
    );

    minutes(30);
    await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.SMS, {
      path: FROM,
      destination: "+1",
      recipient: "+15555550100",
    });

    expect(smsStatus().state).toBe(ServerSendingState.Working);
  });

  test("one ending undelivered with 30003 leaves SMS as it was, and its number is listed", async () => {
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.SMS);
    minutes(1);
    await undelivered("+15555550123", 30003);

    expect(smsStatus().state).toBe(ServerSendingState.Working);
    expect(smsStatus().recipientRefusals).toEqual([
      {
        recipient: "+15555550123",
        reason: "Twilio error 30003: The phone is off or out of reach.",
        at: new Date(START + 60 * 1000).toISOString(),
      },
    ]);
  });

  test("the numbers of failures that are not one recipient's are never kept, only told apart", async () => {
    for (let i: number = 0; i < 5; i++) {
      minutes(i);
      await undelivered(`+1555555010${i}`, 30007);
    }

    const stored: string = JSON.stringify(storedConfig!["serverSendingHealth"]);

    expect(stored).not.toContain("+1555555010");
    expect(stored).toContain(
      ServerDeliveryOutcome.getRecipientKey("+15555550100"),
    );
    // Filtered, to five numbers: the server's, not theirs.
    expect(smsStatus().state).toBe(ServerSendingState.Failing);
  });
});

describe("pushes Apple or Google refused after Expo took them", () => {
  const CREDENTIALS: string =
    "Apple or Google refused the push credentials of the OneUptime push relay (InvalidCredentials). Contact OneUptime support.";

  test("a receipt with InvalidCredentials puts Push in Failing; pushes Expo keeps accepting do not end it; a push delivered does", async () => {
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push);

    minutes(15);
    await ServerSendingOutcomes.recordNotDelivered(
      ServerSendingChannel.Push,
      CREDENTIALS,
      { kind: ServerDeliveryFailureKind.Account, path: "ios" },
    );

    expect(pushStatus()).toMatchObject({
      state: ServerSendingState.Failing,
      lastFailure: CREDENTIALS,
      isUndelivered: true,
    });

    minutes(20);
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push);
    minutes(90);
    await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push);

    expect(pushStatus().state).toBe(ServerSendingState.Failing);

    // A push to an Android phone, delivered: Apple's credentials still fail.
    await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.Push, {
      path: "android",
    });

    expect(pushStatus().state).toBe(ServerSendingState.Failing);

    await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.Push, {
      path: "ios",
    });

    expect(pushStatus().state).toBe(ServerSendingState.Working);
  });
});
