import { describe, expect, test } from "@jest/globals";
import ServerCredentialsCheck, {
  MAX_SERVER_CREDENTIALS_REASON_LENGTH,
  SERVER_CREDENTIALS_CHECK_INTERVAL_MS,
  SERVER_CREDENTIALS_RECHECK_INTERVAL_MS,
  ServerCredentialsCheckResult,
} from "../../../Types/ServerSending/ServerCredentialsCheck";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingHealthEntry,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * WHETHER THE PROVIDERS STILL TAKE THE SERVER'S CREDENTIALS (#12949).
 *
 * A check that reads and never sends is written on the channel's own
 * entry: refused, the channel fails in the provider's words, since the
 * first check that refused them; taken, a refusal ends, and a channel
 * nobody has tested stays untested - a check is never a send; could not
 * tell, it says why and changes nothing else. A send that goes out ends a
 * refusal. The next check is due a day later, or an hour later while the
 * credentials are refused or the check could not tell.
 */

const NOW: Date = new Date("2026-12-04T08:00:00.000Z");

const TWILIO_REFUSED: string =
  "Twilio error 20003: Twilio did not accept the account's credentials.";

const SUSPENDED: string =
  "Twilio says the account is suspended: it sends no SMS and makes no calls until Twilio restores it.";

function hoursBefore(hours: number): string {
  return new Date(NOW.getTime() - hours * 60 * 60 * 1000).toISOString();
}

function entry(
  overrides: Partial<ServerSendingHealthEntry> = {},
): ServerSendingHealthEntry {
  return {
    lastSucceededAt: null,
    lastFailedAt: null,
    failingSince: null,
    lastFailure: null,
    ...overrides,
  };
}

function statusOf(
  value: ServerSendingHealthEntry,
  setUpProblem: string | null = null,
): ServerChannelStatus {
  return ServerSendingStatusUtil.getStatus({
    channel: ServerSendingChannel.SMS,
    setUpProblem: setUpProblem,
    entry: value,
  });
}

describe("a check, written on the channel's entry", () => {
  test("refused: the channel fails since the check, in the provider's words, and nothing else of the entry changes", () => {
    const before: ServerSendingHealthEntry = entry({
      lastSucceededAt: hoursBefore(24 * 30),
    });
    const after: ServerSendingHealthEntry = ServerCredentialsCheck.withChecked(
      before,
      { result: ServerCredentialsCheckResult.Refused, reason: TWILIO_REFUSED },
      NOW,
    );

    expect(after).toEqual({
      ...before,
      credentialsCheckedAt: NOW.toISOString(),
      credentialsProblem: TWILIO_REFUSED,
      credentialsFailingSince: NOW.toISOString(),
    });
    expect(before.credentialsProblem).toBeUndefined();

    expect(statusOf(after)).toEqual({
      channel: ServerSendingChannel.SMS,
      state: ServerSendingState.Failing,
      hasWorked: true,
      lastWorkedAt: hoursBefore(24 * 30),
      failingSince: NOW.toISOString(),
      lastFailure: TWILIO_REFUSED,
      setUpProblem: null,
      credentialsCheckedAt: NOW.toISOString(),
      isCredentialsRefused: true,
    });
  });

  test("a suspended account, refused on a channel never tested: failing, in Twilio's words", () => {
    const status: ServerChannelStatus = statusOf(
      ServerCredentialsCheck.withChecked(
        entry(),
        { result: ServerCredentialsCheckResult.Refused, reason: SUSPENDED },
        NOW,
      ),
    );

    expect(status.state).toBe(ServerSendingState.Failing);
    expect(status.hasWorked).toBe(false);
    expect(status.lastFailure).toBe(SUSPENDED);
    expect(status.isCredentialsRefused).toBe(true);
  });

  test("refused again: still failing since the first check that refused them, in the latest words", () => {
    const first: ServerSendingHealthEntry = ServerCredentialsCheck.withChecked(
      entry(),
      { result: ServerCredentialsCheckResult.Refused, reason: TWILIO_REFUSED },
      new Date(hoursBefore(2)),
    );
    const second: ServerSendingHealthEntry = ServerCredentialsCheck.withChecked(
      first,
      { result: ServerCredentialsCheckResult.Refused, reason: SUSPENDED },
      NOW,
    );

    expect(second.credentialsFailingSince).toBe(hoursBefore(2));
    expect(second.credentialsCheckedAt).toBe(NOW.toISOString());
    expect(second.credentialsProblem).toBe(SUSPENDED);
    expect(statusOf(second).failingSince).toBe(hoursBefore(2));
  });

  test("refused with no words: says the provider refused them", () => {
    expect(
      ServerCredentialsCheck.withChecked(
        entry(),
        { result: ServerCredentialsCheckResult.Refused, reason: "  " },
        NOW,
      ).credentialsProblem,
    ).toBe("The provider refused the credentials.");
  });

  test("taken: a refusal ends, and a channel nobody has tested stays untested - a check is never a send", () => {
    const refused: ServerSendingHealthEntry =
      ServerCredentialsCheck.withChecked(
        entry(),
        {
          result: ServerCredentialsCheckResult.Refused,
          reason: TWILIO_REFUSED,
        },
        new Date(hoursBefore(1)),
      );
    const taken: ServerSendingHealthEntry = ServerCredentialsCheck.withChecked(
      refused,
      { result: ServerCredentialsCheckResult.Accepted },
      NOW,
    );

    expect(taken).toEqual({
      ...entry(),
      credentialsCheckedAt: NOW.toISOString(),
    });
    expect(taken.lastSucceededAt).toBeNull();
    expect(statusOf(taken)).toEqual({
      channel: ServerSendingChannel.SMS,
      state: ServerSendingState.Untested,
      hasWorked: false,
      lastWorkedAt: null,
      failingSince: null,
      lastFailure: null,
      setUpProblem: null,
      credentialsCheckedAt: NOW.toISOString(),
    });
  });

  test("taken, on a channel whose sends fail: still failing, as its sends say", () => {
    const status: ServerChannelStatus = statusOf(
      ServerCredentialsCheck.withChecked(
        entry({
          failingSince: hoursBefore(3),
          lastFailedAt: hoursBefore(1),
          lastFailure:
            "Twilio error 21606: The sending number cannot send SMS for this Twilio account.",
        }),
        { result: ServerCredentialsCheckResult.Accepted },
        NOW,
      ),
    );

    expect(status.state).toBe(ServerSendingState.Failing);
    expect(status.failingSince).toBe(hoursBefore(3));
    expect(status.isCredentialsRefused).toBeUndefined();
    expect(status.credentialsCheckedAt).toBe(NOW.toISOString());
  });

  test("could not tell: says why, and changes nothing else", () => {
    const working: ServerSendingHealthEntry = entry({
      lastSucceededAt: hoursBefore(5),
    });
    const after: ServerSendingHealthEntry = ServerCredentialsCheck.withChecked(
      working,
      {
        result: ServerCredentialsCheckResult.Unchecked,
        reason: "Twilio did not answer within 20 seconds.",
      },
      NOW,
    );
    const status: ServerChannelStatus = statusOf(after);

    expect(status.state).toBe(ServerSendingState.Working);
    expect(status.credentialsCheckedAt).toBe(NOW.toISOString());
    expect(status.credentialsUnchecked).toBe(
      "Twilio did not answer within 20 seconds.",
    );
    expect(status.isCredentialsRefused).toBeUndefined();
  });

  test("could not tell, after a refusal: the refusal stands, and says nothing of why the check could not tell", () => {
    const refused: ServerSendingHealthEntry =
      ServerCredentialsCheck.withChecked(
        entry(),
        {
          result: ServerCredentialsCheckResult.Refused,
          reason: TWILIO_REFUSED,
        },
        new Date(hoursBefore(1)),
      );
    const status: ServerChannelStatus = statusOf(
      ServerCredentialsCheck.withChecked(
        refused,
        { result: ServerCredentialsCheckResult.Unchecked, reason: "" },
        NOW,
      ),
    );

    expect(status.state).toBe(ServerSendingState.Failing);
    expect(status.lastFailure).toBe(TWILIO_REFUSED);
    expect(status.failingSince).toBe(hoursBefore(1));
    expect(status.isCredentialsRefused).toBe(true);
    expect(status.credentialsUnchecked).toBeUndefined();
  });

  test("a send refused while the credentials are refused: the send's own words are said first", () => {
    const status: ServerChannelStatus = statusOf(
      ServerSendingStatusUtil.withFailed(
        ServerCredentialsCheck.withChecked(
          entry(),
          {
            result: ServerCredentialsCheckResult.Refused,
            reason: TWILIO_REFUSED,
          },
          new Date(hoursBefore(2)),
        ),
        "Authenticate (Twilio error 20003)",
        NOW,
      ),
    );

    expect(status.state).toBe(ServerSendingState.Failing);
    expect(status.lastFailure).toBe("Authenticate (Twilio error 20003)");
    expect(status.failingSince).toBe(NOW.toISOString());
    expect(status.isCredentialsRefused).toBeUndefined();
  });

  test("a send that goes out ends a refusal, is written at once, and the next check is due", () => {
    const refused: ServerSendingHealthEntry =
      ServerCredentialsCheck.withChecked(
        entry({ lastSucceededAt: hoursBefore(0.5) }),
        {
          result: ServerCredentialsCheckResult.Refused,
          reason: TWILIO_REFUSED,
        },
        new Date(hoursBefore(0.25)),
      );

    // Within the hour a send that went out is otherwise not written again.
    expect(ServerSendingStatusUtil.shouldWriteSucceeded(refused, NOW)).toBe(
      true,
    );

    const sent: ServerSendingHealthEntry =
      ServerSendingStatusUtil.withSucceeded(refused, NOW);

    expect(sent.credentialsProblem).toBeUndefined();
    expect(sent.credentialsFailingSince).toBeUndefined();
    expect(sent.credentialsCheckedAt).toBeUndefined();
    expect(statusOf(sent).state).toBe(ServerSendingState.Working);
    expect(ServerCredentialsCheck.isDue(sent, NOW)).toBe(true);
  });

  test("a send that goes out keeps a check that took the credentials", () => {
    const taken: ServerSendingHealthEntry = ServerCredentialsCheck.withChecked(
      entry(),
      { result: ServerCredentialsCheckResult.Accepted },
      new Date(hoursBefore(2)),
    );

    expect(
      ServerSendingStatusUtil.withSucceeded(taken, NOW).credentialsCheckedAt,
    ).toBe(hoursBefore(2));
  });

  test("a channel that is not set up says nothing of a check", () => {
    const status: ServerChannelStatus = statusOf(
      ServerCredentialsCheck.withChecked(
        entry(),
        {
          result: ServerCredentialsCheckResult.Refused,
          reason: TWILIO_REFUSED,
        },
        NOW,
      ),
      "Twilio is not set up.",
    );

    expect(status.state).toBe(ServerSendingState.NotSetUp);
    expect(status.credentialsCheckedAt).toBeUndefined();
    expect(status.isCredentialsRefused).toBeUndefined();
  });
});

describe("when the next check is due", () => {
  const taken: (checkedAt: string) => ServerSendingHealthEntry = (
    checkedAt: string,
  ): ServerSendingHealthEntry => {
    return entry({ credentialsCheckedAt: checkedAt });
  };

  test.each([
    ["never checked", entry(), true],
    ["a time that is none", taken("not a time"), true],
    ["taken an hour ago", taken(hoursBefore(1)), false],
    ["taken 22 hours ago", taken(hoursBefore(22)), false],
    ["taken 23 hours ago", taken(hoursBefore(23)), true],
    ["taken two days ago", taken(hoursBefore(48)), true],
    [
      "refused half an hour ago",
      entry({
        credentialsCheckedAt: hoursBefore(0.5),
        credentialsProblem: TWILIO_REFUSED,
      }),
      false,
    ],
    [
      "refused an hour ago",
      entry({
        credentialsCheckedAt: hoursBefore(1),
        credentialsProblem: TWILIO_REFUSED,
      }),
      true,
    ],
    [
      "could not tell an hour ago",
      entry({
        credentialsCheckedAt: hoursBefore(1),
        credentialsUnchecked: "Twilio did not answer.",
      }),
      true,
    ],
    [
      "dated a day ahead: a clock that went back",
      taken(hoursBefore(-24)),
      true,
    ],
    ["dated a minute ahead", taken(hoursBefore(-1 / 60)), false],
  ])("%s", (_name: string, value: ServerSendingHealthEntry, isDue: boolean) => {
    expect(ServerCredentialsCheck.isDue(value, NOW)).toBe(isDue);
  });

  test("a day, less the hour a check may come late by; an hour while refused", () => {
    expect(SERVER_CREDENTIALS_CHECK_INTERVAL_MS).toBe(23 * 60 * 60 * 1000);
    expect(SERVER_CREDENTIALS_RECHECK_INTERVAL_MS).toBe(60 * 60 * 1000);
  });
});

describe("what the stored entry reads back", () => {
  test("a check's fields round-trip through the stored column", () => {
    const written: ServerSendingHealthEntry =
      ServerCredentialsCheck.withChecked(
        entry({ lastSucceededAt: hoursBefore(48) }),
        {
          result: ServerCredentialsCheckResult.Refused,
          reason: TWILIO_REFUSED,
        },
        NOW,
      );

    expect(
      ServerSendingStatusUtil.readEntry(JSON.parse(JSON.stringify(written))),
    ).toEqual(written);

    const unchecked: ServerSendingHealthEntry =
      ServerCredentialsCheck.withChecked(
        entry(),
        {
          result: ServerCredentialsCheckResult.Unchecked,
          reason: "Mailgun did not let this API key read the domain.",
        },
        NOW,
      );

    expect(
      ServerSendingStatusUtil.readEntry(JSON.parse(JSON.stringify(unchecked))),
    ).toEqual(unchecked);
  });

  test("what is not a time or a text is left out, and a refusal's start only with its words", () => {
    expect(
      ServerCredentialsCheck.readFields({
        credentialsCheckedAt: "yesterday-ish",
        credentialsProblem: 20003,
        credentialsFailingSince: NOW.toISOString(),
        credentialsUnchecked: { reason: "no" },
      }),
    ).toEqual({});

    expect(
      ServerCredentialsCheck.readFields({
        credentialsCheckedAt: NOW.toISOString(),
        credentialsProblem: `  ${TWILIO_REFUSED}\n`,
        credentialsFailingSince: "not a time",
      }),
    ).toEqual({
      credentialsCheckedAt: NOW.toISOString(),
      credentialsProblem: TWILIO_REFUSED,
    });
  });

  test("a long answer is cut to what is kept", () => {
    const fields: Partial<ServerSendingHealthEntry> =
      ServerCredentialsCheck.readFields({
        credentialsProblem: "x".repeat(
          MAX_SERVER_CREDENTIALS_REASON_LENGTH * 2,
        ),
      });

    expect(fields.credentialsProblem).toHaveLength(
      MAX_SERVER_CREDENTIALS_REASON_LENGTH,
    );
  });
});

describe("what a browser reads back", () => {
  test("when the credentials were checked and what was found, as the server said it", () => {
    const answer: ServerSendingStatusAnswer = {
      channels: [
        statusOf(
          ServerCredentialsCheck.withChecked(
            entry(),
            {
              result: ServerCredentialsCheckResult.Refused,
              reason: TWILIO_REFUSED,
            },
            NOW,
          ),
        ),
        {
          ...statusOf(
            ServerCredentialsCheck.withChecked(
              entry({ lastSucceededAt: hoursBefore(5) }),
              {
                result: ServerCredentialsCheckResult.Unchecked,
                reason: "Twilio did not answer within 20 seconds.",
              },
              NOW,
            ),
          ),
          channel: ServerSendingChannel.Call,
        },
      ],
      globalProbes: null,
    };

    expect(
      ServerSendingStatusUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });

  test("a refusal only of a channel that fails, and a reason only beside a time", () => {
    const parsed: ServerSendingStatusAnswer | null =
      ServerSendingStatusUtil.parseAnswer({
        channels: [
          {
            channel: ServerSendingChannel.SMS,
            state: ServerSendingState.Working,
            hasWorked: true,
            lastWorkedAt: hoursBefore(1),
            isCredentialsRefused: true,
            credentialsUnchecked: "Twilio did not answer.",
          },
        ],
      });

    expect(parsed?.channels[0]?.isCredentialsRefused).toBeUndefined();
    expect(parsed?.channels[0]?.credentialsUnchecked).toBeUndefined();
    expect(parsed?.channels[0]?.credentialsCheckedAt).toBeUndefined();
  });
});
