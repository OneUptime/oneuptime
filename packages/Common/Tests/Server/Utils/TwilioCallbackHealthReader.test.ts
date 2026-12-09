import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { readTwilioCallbacks } from "../../../Server/Utils/TwilioCallbackHealthReader";
import PositiveNumber from "../../../Types/PositiveNumber";
import SmsStatus from "../../../Types/SmsStatus";
import CallStatus from "../../../Types/Call/CallStatus";
import {
  InstallationHealthTwilioCallbacks,
  TwilioCallbackKey,
  TwilioCallbackKindReading,
} from "../../../Types/InstallationHealth/TwilioCallbacks";

/*
 * WHAT ONEUPTIME HEALTH READS OF TWILIO'S CALLBACKS (#12940).
 *
 * The refusals every App server counted, from Valkey, and from the logs
 * the SMS left at Sending and the calls at Calling - those of the last day
 * that asked for a status callback and have waited more than half an hour
 * - with the newest of them, the newest that did get its status, and
 * whether on-call calls go out through Twilio. A part that cannot be read
 * is null, never "none"; nothing throws.
 */

const mockSmsCount: MockFunction = getJestMockFunction();
const mockSmsFindOne: MockFunction = getJestMockFunction();
const mockCallCount: MockFunction = getJestMockFunction();
const mockCallFindOne: MockFunction = getJestMockFunction();
const mockHealthRead: MockFunction = getJestMockFunction();
const mockLoggerError: MockFunction = getJestMockFunction();

jest.mock("../../../Server/Services/SmsLogService", () => {
  return {
    __esModule: true,
    default: {
      countBy: (...args: Array<unknown>): unknown => {
        return mockSmsCount(...args);
      },
      findOneBy: (...args: Array<unknown>): unknown => {
        return mockSmsFindOne(...args);
      },
    },
  };
});

jest.mock("../../../Server/Services/CallLogService", () => {
  return {
    __esModule: true,
    default: {
      countBy: (...args: Array<unknown>): unknown => {
        return mockCallCount(...args);
      },
      findOneBy: (...args: Array<unknown>): unknown => {
        return mockCallFindOne(...args);
      },
    },
  };
});

jest.mock("../../../Server/Utils/TwilioCallbackHealth", () => {
  return {
    __esModule: true,
    default: {
      read: (...args: Array<unknown>): unknown => {
        return mockHealthRead(...args);
      },
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      error: (...args: Array<unknown>): unknown => {
        return mockLoggerError(...args);
      },
      debug: (): void => {},
      warn: (): void => {},
      info: (): void => {},
    },
  };
});

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const at: (hoursBefore: number) => Date = (hoursBefore: number): Date => {
  return new Date(NOW.getTime() - hoursBefore * 60 * 60 * 1000);
};

interface ReadArgs {
  query: Record<string, unknown>;
  sort?: Record<string, unknown>;
  props: Record<string, unknown>;
}

const KINDS: Array<TwilioCallbackKindReading> = [
  {
    kind: TwilioCallbackKey.Keypad,
    refused: 1,
    lastRefusedAt: at(1).toISOString(),
    lastRefusalReason: "It carries no X-Twilio-Signature header.",
    lastAcceptedAt: null,
  },
];

// What a log read answers, by what it asked: waiting, answered or an on-call call.
const answerBy: (answers: {
  waiting: Date | null;
  answered: Date | null;
  onCall?: boolean;
}) => (args: ReadArgs) => Promise<unknown> = (answers: {
  waiting: Date | null;
  answered: Date | null;
  onCall?: boolean;
}): ((args: ReadArgs) => Promise<unknown>) => {
  return async (args: ReadArgs): Promise<unknown> => {
    if (args.query["userOnCallLogTimelineId"]) {
      return answers.onCall ? { _id: "a-call" } : null;
    }

    const status: unknown = args.query["status"];
    const isWaiting: boolean =
      status === SmsStatus.Sending || status === CallStatus.Calling;
    const createdAt: Date | null = isWaiting
      ? answers.waiting
      : answers.answered;

    return createdAt ? { createdAt: createdAt } : null;
  };
};

beforeEach(() => {
  jest.clearAllMocks();
  mockHealthRead.mockResolvedValue(KINDS as never);
  mockSmsCount.mockResolvedValue(new PositiveNumber(12) as never);
  mockCallCount.mockResolvedValue(new PositiveNumber(3) as never);
  mockSmsFindOne.mockImplementation(
    answerBy({ waiting: at(3), answered: at(20) }) as never,
  );
  mockCallFindOne.mockImplementation(
    answerBy({ waiting: at(2), answered: null, onCall: true }) as never,
  );
});

describe("what OneUptime Health reads of Twilio's callbacks", () => {
  test("the refusals, the SMS and calls still waiting, the newest of each, and on-call calls in use", async () => {
    const callbacks: InstallationHealthTwilioCallbacks =
      await readTwilioCallbacks({ now: NOW });

    expect(callbacks).toEqual({
      kinds: KINDS,
      unanswered: {
        sms: 12,
        calls: 3,
        // The call, 2 hours ago, is newer than the SMS, 3 hours ago.
        newestUnansweredAt: at(2).toISOString(),
        newestAnsweredAt: at(20).toISOString(),
      },
      isOnCallCallsInUse: true,
      readAt: NOW.toISOString(),
    });
  });

  test("counts only what asked for a status callback and still waits for it, read as root", async () => {
    await readTwilioCallbacks({ now: NOW });

    const smsCounted: ReadArgs = mockSmsCount.mock.calls[0]![0] as ReadArgs;
    const callsCounted: ReadArgs = mockCallCount.mock.calls[0]![0] as ReadArgs;

    expect(smsCounted.query["status"]).toBe(SmsStatus.Sending);
    expect(smsCounted.query["statusCallbackToken"]).toBeDefined();
    expect(smsCounted.query["createdAt"]).toBeDefined();
    expect(smsCounted.props).toEqual({ isRoot: true });
    expect(callsCounted.query["status"]).toBe(CallStatus.Calling);
    expect(callsCounted.query["statusCallbackToken"]).toBeDefined();
    expect(callsCounted.props).toEqual({ isRoot: true });

    // The newest waiting, and the newest answered, of each: one row each.
    for (const read of [
      ...mockSmsFindOne.mock.calls,
      ...mockCallFindOne.mock.calls,
    ]) {
      const args: ReadArgs = read[0] as ReadArgs;

      expect(args.props).toEqual({ isRoot: true });
      expect(args.query["statusCallbackToken"]).toBeDefined();
    }

    expect(mockSmsFindOne).toHaveBeenCalledTimes(2);
    // And whether an on-call call went out through Twilio.
    expect(mockCallFindOne).toHaveBeenCalledTimes(3);
  });

  test("nothing waiting, and no on-call call, is said as such", async () => {
    mockSmsCount.mockResolvedValue(new PositiveNumber(0) as never);
    mockCallCount.mockResolvedValue(new PositiveNumber(0) as never);
    mockSmsFindOne.mockImplementation(
      answerBy({ waiting: null, answered: at(0.1) }) as never,
    );
    mockCallFindOne.mockImplementation(
      answerBy({ waiting: null, answered: null }) as never,
    );

    const callbacks: InstallationHealthTwilioCallbacks =
      await readTwilioCallbacks({ now: NOW });

    expect(callbacks.unanswered).toEqual({
      sms: 0,
      calls: 0,
      newestUnansweredAt: null,
      newestAnsweredAt: at(0.1).toISOString(),
    });
    expect(callbacks.isOnCallCallsInUse).toBe(false);
  });

  test("logs that cannot be read are null, never none - and the refusals are still read", async () => {
    mockCallCount.mockRejectedValue(new Error("connection refused") as never);

    const callbacks: InstallationHealthTwilioCallbacks =
      await readTwilioCallbacks({ now: NOW });

    expect(callbacks.unanswered).toBe(null);
    expect(callbacks.isOnCallCallsInUse).toBe(false);
    expect(callbacks.kinds).toEqual(KINDS);
    expect(mockLoggerError).toHaveBeenCalled();
  });

  test("refusals that cannot be read are null, and the logs are still read", async () => {
    mockHealthRead.mockResolvedValue(null as never);

    expect((await readTwilioCallbacks({ now: NOW })).kinds).toBe(null);

    mockHealthRead.mockRejectedValue(new Error("Valkey is down") as never);

    const callbacks: InstallationHealthTwilioCallbacks =
      await readTwilioCallbacks({ now: NOW });

    expect(callbacks.kinds).toBe(null);
    expect(callbacks.unanswered?.sms).toBe(12);
  });
});
