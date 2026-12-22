import { describe, expect, test } from "@jest/globals";
import ServerDeliveryHealth, {
  MAX_SERVER_DELIVERY_FAILURES,
  ServerDeliveryFailure,
  ServerDeliveryFailureKind,
  ServerNotDeliveredReport,
} from "../../../Types/ServerSending/ServerDeliveryHealth";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingHealthEntry,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * WHAT WAS SAID AFTER THE PROVIDER TOOK THE SERVER'S MESSAGES (#12936).
 *
 * Kept apart from whether the provider took the sends: only a pattern of
 * failures says the channel fails, only a message delivered ends it, and a
 * send the provider accepts never does.
 */

const A2P: string =
  "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.";
const FILTERED: string =
  "Twilio error 30007: Twilio or the carrier filtered the SMS as spam.";
const US_NUMBER: string = "+14155550100";
const UK_NUMBER: string = "+447700900100";

const START: number = Date.UTC(2026, 11, 4, 9, 0, 0);

function at(minutes: number): Date {
  return new Date(START + minutes * 60 * 1000);
}

// A channel whose sends go out: Twilio takes every SMS.
function working(): ServerSendingHealthEntry {
  return {
    lastSucceededAt: at(0).toISOString(),
    lastFailedAt: null,
    failingSince: null,
    lastFailure: null,
  };
}

function notDelivered(
  entry: ServerSendingHealthEntry,
  report: Partial<ServerNotDeliveredReport>,
  minutes: number,
): ServerSendingHealthEntry {
  return ServerDeliveryHealth.withNotDelivered(
    entry,
    {
      kind: ServerDeliveryFailureKind.Sender,
      reason: A2P,
      path: US_NUMBER,
      recipientKey: "key-1",
      ...report,
    },
    at(minutes),
  );
}

function state(entry: ServerSendingHealthEntry): ServerSendingState {
  return ServerSendingStatusUtil.getState({ isSetUp: true, entry: entry });
}

function status(entry: ServerSendingHealthEntry): ServerChannelStatus {
  return ServerSendingStatusUtil.getStatus({
    channel: ServerSendingChannel.SMS,
    setUpProblem: null,
    entry: entry,
  });
}

// Five of the sender's, a minute apart, from `first`.
function fiveRefused(
  entry: ServerSendingHealthEntry,
  first: number,
): ServerSendingHealthEntry {
  let next: ServerSendingHealthEntry = entry;

  for (let i: number = 0; i < 5; i++) {
    next = notDelivered(next, { recipientKey: `key-${i}` }, first + i);
  }

  return next;
}

describe("a pattern, never one message", () => {
  test("five SMS the carriers refused for the sending number within the hour: SMS fails, since the first, in Twilio's code's words", () => {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 4; i++) {
      entry = notDelivered(entry, {}, 1 + i);
      expect(state(entry)).toBe(ServerSendingState.Working);
    }

    entry = notDelivered(entry, {}, 5);

    expect(state(entry)).toBe(ServerSendingState.Failing);
    expect(status(entry)).toMatchObject({
      state: ServerSendingState.Failing,
      failingSince: at(1).toISOString(),
      lastFailure: A2P,
      isUndelivered: true,
    });
  });

  test("five spread over more than an hour make none", () => {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 5; i++) {
      entry = notDelivered(entry, {}, i * 20);
    }

    expect(state(entry)).toBe(ServerSendingState.Working);
  });

  test("unclear failures - filtered, say - only to three recipients at least", () => {
    let toOne: ServerSendingHealthEntry = working();
    let toThree: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 5; i++) {
      toOne = notDelivered(
        toOne,
        { kind: ServerDeliveryFailureKind.Unclear, reason: FILTERED },
        i,
      );
      toThree = notDelivered(
        toThree,
        {
          kind: ServerDeliveryFailureKind.Unclear,
          reason: FILTERED,
          recipientKey: `key-${i % 3}`,
        },
        i,
      );
    }

    expect(state(toOne)).toBe(ServerSendingState.Working);
    expect(state(toThree)).toBe(ServerSendingState.Failing);
  });

  test("the account's credentials refused: one is enough", () => {
    const entry: ServerSendingHealthEntry = notDelivered(
      working(),
      {
        kind: ServerDeliveryFailureKind.Account,
        reason: "Push credentials refused (InvalidCredentials).",
        path: "ios",
        recipientKey: undefined,
      },
      3,
    );

    expect(state(entry)).toBe(ServerSendingState.Failing);
    expect(entry.deliveryFailingSince).toBe(at(3).toISOString());
  });

  test("the streak keeps at most ten, newest first", () => {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 15; i++) {
      entry = notDelivered(entry, {}, i);
    }

    expect(entry.deliveryFailures).toHaveLength(MAX_SERVER_DELIVERY_FAILURES);
    expect(entry.deliveryFailures![0]!.at).toBe(at(14).toISOString());
  });
});

describe("only a message delivered ends it", () => {
  test("pages Twilio keeps accepting neither say SMS works again nor move since when it fails", () => {
    const failing: ServerSendingHealthEntry = fiveRefused(working(), 1);
    const since: string | null = status(failing).failingSince;

    const accepted: ServerSendingHealthEntry =
      ServerSendingStatusUtil.withSucceeded(failing, at(30), "+15555550123");

    expect(state(accepted)).toBe(ServerSendingState.Failing);
    expect(status(accepted).failingSince).toBe(since);
    expect(ServerSendingStatusUtil.shouldWriteSucceeded(accepted, at(31))).toBe(
      false,
    );

    // More refused meanwhile: still since the first.
    const more: ServerSendingHealthEntry = notDelivered(accepted, {}, 40);

    expect(status(more).failingSince).toBe(since);
  });

  test("an SMS delivered from the number that failed: SMS works again", () => {
    const failing: ServerSendingHealthEntry = fiveRefused(working(), 1);

    expect(
      ServerDeliveryHealth.shouldWriteDelivered(failing, { path: US_NUMBER }),
    ).toBe(true);

    const delivered: ServerSendingHealthEntry =
      ServerDeliveryHealth.withDelivered(failing, { path: US_NUMBER });

    expect(state(delivered)).toBe(ServerSendingState.Working);
    expect(delivered.deliveryFailures).toBeUndefined();
    expect(delivered.deliveryFailingSince).toBeUndefined();
    expect(status(delivered).isUndelivered).toBeUndefined();
  });

  test("an SMS delivered from another number leaves the one that fails failing", () => {
    const failing: ServerSendingHealthEntry = fiveRefused(working(), 1);

    expect(
      ServerDeliveryHealth.shouldWriteDelivered(failing, { path: UK_NUMBER }),
    ).toBe(false);
    expect(
      state(ServerDeliveryHealth.withDelivered(failing, { path: UK_NUMBER })),
    ).toBe(ServerSendingState.Failing);
  });

  test("a report that names no way ends every failure", () => {
    const failing: ServerSendingHealthEntry = fiveRefused(working(), 1);

    expect(state(ServerDeliveryHealth.withDelivered(failing, {}))).toBe(
      ServerSendingState.Working,
    );
  });

  test("delivered before a pattern: the failures before it on its way are over", () => {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 4; i++) {
      entry = notDelivered(entry, {}, i);
    }

    entry = ServerDeliveryHealth.withDelivered(entry, { path: US_NUMBER });
    entry = notDelivered(entry, {}, 10);

    // One since the delivered one: no pattern.
    expect(state(entry)).toBe(ServerSendingState.Working);
  });

  test("a server whose messages arrive writes nothing for them", () => {
    expect(
      ServerDeliveryHealth.shouldWriteDelivered(working(), {
        path: US_NUMBER,
        recipient: "+15555550123",
      }),
    ).toBe(false);
  });

  test("a message delivered to a number kept as refused takes it off", () => {
    const refused: ServerSendingHealthEntry =
      ServerSendingStatusUtil.withRecipientRefused(
        working(),
        "+15555550123",
        "Twilio error 30003: The phone is off or out of reach.",
        at(1),
      );

    expect(
      ServerDeliveryHealth.shouldWriteDelivered(refused, {
        recipient: "+15555550123",
      }),
    ).toBe(true);
    expect(
      ServerDeliveryHealth.withDelivered(refused, {
        recipient: "+15555550123",
      }).recipientRefusals,
    ).toBeUndefined();
  });
});

describe("what is written, and how often", () => {
  test("every failure until the pattern; then a new way, a new reason, or the same an hour later", () => {
    const failing: ServerSendingHealthEntry = fiveRefused(working(), 1);
    const report: ServerNotDeliveredReport = {
      kind: ServerDeliveryFailureKind.Sender,
      reason: A2P,
      path: US_NUMBER,
    };

    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(working(), report, at(1)),
    ).toBe(true);
    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(failing, report, at(10)),
    ).toBe(false);
    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(
        failing,
        { ...report, path: UK_NUMBER },
        at(10),
      ),
    ).toBe(true);
    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(
        failing,
        { ...report, reason: FILTERED },
        at(10),
      ),
    ).toBe(true);
    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(failing, report, at(66)),
    ).toBe(true);
  });

  test("read back whole from what was stored, and a stored failure that is not one is left out", () => {
    const failing: ServerSendingHealthEntry = fiveRefused(working(), 1);
    const stored: Record<string, unknown> = JSON.parse(
      JSON.stringify({
        ...failing,
        deliveryFailures: [
          ...failing.deliveryFailures!,
          { at: "not a date", kind: "sender" },
        ],
      }),
    ) as Record<string, unknown>;

    const read: ServerSendingHealthEntry =
      ServerSendingStatusUtil.readEntry(stored);

    expect(read.deliveryFailures).toEqual(failing.deliveryFailures);
    expect(read.deliveryFailingSince).toBe(failing.deliveryFailingSince);
    expect(read.lastDeliveryFailure).toBe(A2P);

    expect(
      (read.deliveryFailures || []).every(
        (failure: ServerDeliveryFailure): boolean => {
          return ServerDeliveryHealth.isStreakKind(failure.kind);
        },
      ),
    ).toBe(true);
  });

  test("an entry written before says nothing of deliveries", () => {
    expect(
      ServerSendingStatusUtil.readEntry({
        lastSucceededAt: at(0).toISOString(),
        lastFailedAt: null,
        failingSince: null,
        lastFailure: null,
      }),
    ).toEqual(working());
  });
});

describe("where the channel stands, as a master admin reads it", () => {
  test("a send refused says more, and is said first", () => {
    const both: ServerSendingHealthEntry = ServerSendingStatusUtil.withFailed(
      fiveRefused(working(), 1),
      "Authenticate (Twilio error 20003)",
      at(20),
    );

    expect(status(both)).toMatchObject({
      state: ServerSendingState.Failing,
      failingSince: at(20).toISOString(),
      lastFailure: "Authenticate (Twilio error 20003)",
    });
    expect(status(both).isUndelivered).toBeUndefined();
  });

  test("not delivered is read back in a browser, only of a channel that fails", () => {
    const answer: unknown = JSON.parse(
      JSON.stringify({
        channels: [
          status(fiveRefused(working(), 1)),
          { ...status(working()), isUndelivered: true },
        ],
        globalProbes: null,
      }),
    );

    const parsed: Array<ServerChannelStatus> =
      ServerSendingStatusUtil.parseAnswer(answer)!.channels;

    expect(parsed[0]!.isUndelivered).toBe(true);
    expect(parsed[1]!.isUndelivered).toBeUndefined();
  });
});

describe("refused by the carriers where the SMS was going (#13031)", () => {
  const US: string = "+1";
  const UK: string = "+44";
  const QUEUE_OVERFLOW: string =
    "Twilio error 30001: The SMS queue overflowed.";

  // Five refused by US carriers for A2P 10DLC, from one number, a minute apart.
  function fiveRefusedInTheUs(): ServerSendingHealthEntry {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 5; i++) {
      entry = notDelivered(
        entry,
        { recipientKey: `key-${i}`, destination: US },
        1 + i,
      );
    }

    return entry;
  }

  test("five 30034 to US phones, then an SMS delivered from the same number to a UK phone: SMS still fails", () => {
    const failing: ServerSendingHealthEntry = fiveRefusedInTheUs();

    expect(state(failing)).toBe(ServerSendingState.Failing);
    expect(
      ServerDeliveryHealth.shouldWriteDelivered(failing, {
        path: US_NUMBER,
        destination: UK,
      }),
    ).toBe(false);

    const delivered: ServerSendingHealthEntry =
      ServerDeliveryHealth.withDelivered(failing, {
        path: US_NUMBER,
        destination: UK,
      });

    expect(state(delivered)).toBe(ServerSendingState.Failing);
    expect(status(delivered)).toMatchObject({
      failingSince: at(1).toISOString(),
      lastFailure: A2P,
    });
    expect(delivered.deliveryFailures).toEqual(failing.deliveryFailures);
  });

  test("an SMS delivered from that number to a US phone: SMS works again", () => {
    const failing: ServerSendingHealthEntry = fiveRefusedInTheUs();

    expect(
      ServerDeliveryHealth.shouldWriteDelivered(failing, {
        path: US_NUMBER,
        destination: US,
      }),
    ).toBe(true);

    const delivered: ServerSendingHealthEntry =
      ServerDeliveryHealth.withDelivered(failing, {
        path: US_NUMBER,
        destination: US,
      });

    expect(state(delivered)).toBe(ServerSendingState.Working);
    expect(delivered.deliveryFailures).toBeUndefined();
  });

  test("before a pattern, SMS delivered abroad between them end none of them: the fifth makes one", () => {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 5; i++) {
      entry = notDelivered(
        entry,
        { recipientKey: `key-${i}`, destination: US },
        1 + 2 * i,
      );
      entry = ServerDeliveryHealth.withDelivered(entry, {
        path: US_NUMBER,
        destination: UK,
      });
    }

    expect(state(entry)).toBe(ServerSendingState.Failing);
    expect(entry.deliveryFailingSince).toBe(at(1).toISOString());
  });

  test("a failure of the number as a whole - a queue that overflowed - ends with an SMS delivered from it to anywhere", () => {
    let entry: ServerSendingHealthEntry = working();

    for (let i: number = 0; i < 5; i++) {
      entry = notDelivered(
        entry,
        { recipientKey: `key-${i}`, reason: QUEUE_OVERFLOW },
        1 + i,
      );
    }

    expect(state(entry)).toBe(ServerSendingState.Failing);
    expect(
      state(
        ServerDeliveryHealth.withDelivered(entry, {
          path: US_NUMBER,
          destination: UK,
        }),
      ),
    ).toBe(ServerSendingState.Working);
  });

  test("failures kept before they had a calling code end as they did: with an SMS delivered from their number", () => {
    expect(
      state(
        ServerDeliveryHealth.withDelivered(fiveRefused(working(), 1), {
          path: US_NUMBER,
          destination: UK,
        }),
      ),
    ).toBe(ServerSendingState.Working);
  });

  test("while SMS fails, the first refusal to a calling code the streak does not have is written", () => {
    const failing: ServerSendingHealthEntry = fiveRefusedInTheUs();
    const report: ServerNotDeliveredReport = {
      kind: ServerDeliveryFailureKind.Sender,
      reason: A2P,
      path: US_NUMBER,
      destination: US,
    };

    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(failing, report, at(10)),
    ).toBe(false);
    expect(
      ServerDeliveryHealth.shouldWriteNotDelivered(
        failing,
        { ...report, destination: UK },
        at(10),
      ),
    ).toBe(true);
  });

  test("read back with where it was going, and never anything but a calling code", () => {
    const failing: ServerSendingHealthEntry = fiveRefusedInTheUs();
    const stored: Record<string, unknown> = JSON.parse(
      JSON.stringify({
        ...failing,
        deliveryFailures: [
          {
            at: at(6).toISOString(),
            kind: "sender",
            destination: "+14155550123",
          },
          ...failing.deliveryFailures!,
        ],
      }),
    ) as Record<string, unknown>;

    const read: ServerSendingHealthEntry =
      ServerSendingStatusUtil.readEntry(stored);

    expect(read.deliveryFailures![0]).toEqual({
      at: at(6).toISOString(),
      kind: ServerDeliveryFailureKind.Sender,
    });
    expect(read.deliveryFailures!.slice(1)).toEqual(failing.deliveryFailures);
    expect(read.deliveryFailures![1]!.destination).toBe(US);
  });
});
