import ProjectSendingHealthUtil, {
  ProjectSendingHealth,
  ProjectSendingOutcome,
  ProjectSendingPart,
  ProjectTwilioFailing,
  SMTP_CONFIG_SENDING_PARTS,
  TWILIO_CONFIG_SENDING_PARTS,
} from "../../../Types/ProjectSending/ProjectSendingHealth";
import { TwilioConfigUse } from "../../../Types/CallAndSMS/TwilioConfigUse";
import { JSONObject } from "../../../Types/JSON";
import {
  SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS,
  SERVER_SENDING_THROTTLE_SUSTAINED_MS,
  ServerSendingFailureScope,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER IS DOING (#12937).
 *
 * Each config keeps what the sends through it taught, by the rules the
 * server's own channels keep theirs by: news at once, the same news at
 * most once an hour, a refusal of one recipient never - so a wrong auth
 * token marks the config failing at its first SMS, a number that does not
 * exist (21211) leaves it as it was, and the next SMS that goes out clears
 * it.
 */

const T0: Date = new Date("2026-12-04T09:00:00.000Z");

const at: (offsetMs: number) => Date = (offsetMs: number): Date => {
  return new Date(T0.getTime() + offsetMs);
};

const smsSent: ProjectSendingOutcome = {
  kind: ProjectSendingPart.SMS,
  succeeded: true,
};

const callSent: ProjectSendingOutcome = {
  kind: ProjectSendingPart.Call,
  succeeded: true,
};

// What the SMS sender tells of Twilio refusing the account's credentials.
const smsAuthRefused: ProjectSendingOutcome = {
  kind: ProjectSendingPart.SMS,
  succeeded: false,
  reason: "Authenticate",
  errorCode: "20003",
  scope: ServerSendingFailureScope.Server,
  isAccountWide: true,
};

const smsBadNumber: ProjectSendingOutcome = {
  kind: ProjectSendingPart.SMS,
  succeeded: false,
  reason: "The 'To' number +15005550001 is not a valid phone number.",
  errorCode: "21211",
  scope: ServerSendingFailureScope.Recipient,
};

const record: (
  health: ProjectSendingHealth,
  outcome: ProjectSendingOutcome,
  now: Date,
) => ProjectSendingHealth = (
  health: ProjectSendingHealth,
  outcome: ProjectSendingOutcome,
  now: Date,
): ProjectSendingHealth => {
  return ProjectSendingHealthUtil.isNews(health, outcome, now)
    ? ProjectSendingHealthUtil.withOutcome(health, outcome, now)
    : health;
};

describe("a project's Twilio config, as its SMS and calls go", () => {
  test("a wrong auth token: the first failing SMS marks the account failing, with Twilio's words and code", () => {
    const health: ProjectSendingHealth = record({}, smsAuthRefused, T0);

    expect(health[ProjectSendingPart.Account]).toMatchObject({
      failingSince: T0.toISOString(),
      lastFailure: "Authenticate",
      errorCode: "20003",
    });
    expect(health[ProjectSendingPart.SMS]).toBeUndefined();

    expect(
      ProjectSendingHealthUtil.getStatus(health, TWILIO_CONFIG_SENDING_PARTS),
    ).toMatchObject({
      state: ServerSendingState.Failing,
      failingSince: T0.toISOString(),
      lastFailure: "Authenticate",
      errorCode: "20003",
      failingParts: [ProjectSendingPart.Account],
    });

    // Its account stops its SMS and its calls alike.
    expect(
      ProjectSendingHealthUtil.getTwilioStatus(health, TwilioMessageKind.SMS)
        .state,
    ).toBe(ServerSendingState.Failing);
    expect(
      ProjectSendingHealthUtil.getTwilioStatus(health, TwilioMessageKind.Call)
        .state,
    ).toBe(ServerSendingState.Failing);
  });

  test("the same failure again is not news within the hour, and is an hour later", () => {
    const health: ProjectSendingHealth = record({}, smsAuthRefused, T0);

    expect(
      ProjectSendingHealthUtil.isNews(health, smsAuthRefused, at(60 * 1000)),
    ).toBe(false);
    expect(
      ProjectSendingHealthUtil.isNews(
        health,
        smsAuthRefused,
        at(SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS),
      ),
    ).toBe(true);

    // New words, or a new code, are news at once.
    expect(
      ProjectSendingHealthUtil.isNews(
        health,
        { ...smsAuthRefused, reason: "Account suspended", errorCode: "20005" },
        at(1000),
      ),
    ).toBe(true);
    expect(
      ProjectSendingHealthUtil.isNews(
        health,
        { ...smsAuthRefused, errorCode: "20005" },
        at(1000),
      ),
    ).toBe(true);
  });

  test("a refusal of one number (21211) is never news, and never marks the config failing", () => {
    expect(ProjectSendingHealthUtil.isNews({}, smsBadNumber, T0)).toBe(false);
    expect(ProjectSendingHealthUtil.withOutcome({}, smsBadNumber, T0)).toEqual(
      {},
    );
    expect(
      ProjectSendingHealthUtil.isFailing(
        record({}, smsBadNumber, T0),
        TWILIO_CONFIG_SENDING_PARTS,
      ),
    ).toBe(false);
  });

  test("a successful SMS clears its account, and the config works again", () => {
    const failing: ProjectSendingHealth = record({}, smsAuthRefused, T0);

    expect(ProjectSendingHealthUtil.isNews(failing, smsSent, at(1000))).toBe(
      true,
    );

    const working: ProjectSendingHealth = record(failing, smsSent, at(1000));

    expect(
      ProjectSendingHealthUtil.getStatus(working, TWILIO_CONFIG_SENDING_PARTS),
    ).toMatchObject({
      state: ServerSendingState.Working,
      failingSince: null,
      failingParts: [],
    });
    expect(ProjectSendingHealthUtil.getTwilioFailing(working, null)).toBeNull();
  });

  test("a call through the account clears it too, and an SMS-only failure stays the SMS'", () => {
    const failing: ProjectSendingHealth = record({}, smsAuthRefused, T0);

    expect(
      ProjectSendingHealthUtil.isFailing(
        record(failing, callSent, at(1000)),
        TWILIO_CONFIG_SENDING_PARTS,
      ),
    ).toBe(false);

    // A refusal of SMS alone (a number that cannot send SMS, 21606).
    const smsOnly: ProjectSendingHealth = record(
      {},
      {
        kind: ProjectSendingPart.SMS,
        succeeded: false,
        reason: "'From' number is not a valid message-capable Twilio number",
        errorCode: "21606",
      },
      T0,
    );

    expect(ProjectSendingHealthUtil.getTwilioFailing(smsOnly, null)).toBe(
      ProjectTwilioFailing.Sms,
    );
    expect(
      ProjectSendingHealthUtil.getTwilioStatus(smsOnly, TwilioMessageKind.Call)
        .state,
    ).toBe(ServerSendingState.Untested);

    // A call that goes out says nothing of the SMS.
    expect(
      ProjectSendingHealthUtil.getTwilioFailing(
        record(smsOnly, callSent, at(1000)),
        null,
      ),
    ).toBe(ProjectTwilioFailing.Sms);
  });

  test("a refused account stops what the config is used for", () => {
    const failing: ProjectSendingHealth = record({}, smsAuthRefused, T0);

    expect(ProjectSendingHealthUtil.getTwilioFailing(failing, undefined)).toBe(
      ProjectTwilioFailing.SmsAndCalls,
    );
    expect(
      ProjectSendingHealthUtil.getTwilioFailing(
        failing,
        TwilioConfigUse.SmsOnly,
      ),
    ).toBe(ProjectTwilioFailing.Sms);
    expect(
      ProjectSendingHealthUtil.getTwilioFailing(
        failing,
        TwilioConfigUse.CallsOnly,
      ),
    ).toBe(ProjectTwilioFailing.Calls);
  });

  test("Twilio asking to slow down fails the config only once it has lasted", () => {
    const throttled: ProjectSendingOutcome = {
      kind: ProjectSendingPart.SMS,
      succeeded: false,
      reason: "Too Many Requests",
      errorCode: "20429",
      scope: ServerSendingFailureScope.Throttled,
    };

    const first: ProjectSendingHealth = record({}, throttled, T0);

    expect(
      ProjectSendingHealthUtil.isFailing(first, TWILIO_CONFIG_SENDING_PARTS),
    ).toBe(false);

    const lasting: ProjectSendingHealth = record(
      first,
      throttled,
      at(SERVER_SENDING_THROTTLE_SUSTAINED_MS),
    );

    expect(
      ProjectSendingHealthUtil.getStatus(lasting, TWILIO_CONFIG_SENDING_PARTS),
    ).toMatchObject({
      state: ServerSendingState.Failing,
      failingSince: T0.toISOString(),
      errorCode: "20429",
    });
  });

  test("untested until a message goes out through it", () => {
    expect(
      ProjectSendingHealthUtil.getStatus({}, TWILIO_CONFIG_SENDING_PARTS).state,
    ).toBe(ServerSendingState.Untested);

    const working: ProjectSendingHealth = record({}, smsSent, T0);

    expect(
      ProjectSendingHealthUtil.getStatus(working, TWILIO_CONFIG_SENDING_PARTS),
    ).toMatchObject({
      state: ServerSendingState.Working,
      lastSucceededAt: T0.toISOString(),
    });

    // The same news is written again only an hour later.
    expect(ProjectSendingHealthUtil.isNews(working, smsSent, at(1000))).toBe(
      false,
    );
    expect(
      ProjectSendingHealthUtil.isNews(
        working,
        smsSent,
        at(SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS),
      ),
    ).toBe(true);
  });
});

describe("a project's mail server, as its email goes", () => {
  test("fails for the server's reasons, never for one address, and works again at the next email", () => {
    const refused: ProjectSendingOutcome = {
      kind: ProjectSendingPart.Email,
      succeeded: false,
      reason: "535 5.7.8 Authentication credentials invalid",
      scope: ServerSendingFailureScope.Server,
      // Never the account's: a mail server has none.
      isAccountWide: true,
    };

    const failing: ProjectSendingHealth = record({}, refused, T0);

    expect(failing[ProjectSendingPart.Email]).toMatchObject({
      failingSince: T0.toISOString(),
      lastFailure: "535 5.7.8 Authentication credentials invalid",
    });
    expect(failing[ProjectSendingPart.Account]).toBeUndefined();
    expect(
      ProjectSendingHealthUtil.isFailing(failing, SMTP_CONFIG_SENDING_PARTS),
    ).toBe(true);

    expect(
      ProjectSendingHealthUtil.isNews(
        {},
        {
          kind: ProjectSendingPart.Email,
          succeeded: false,
          reason: "550 5.1.1 No such user",
          scope: ServerSendingFailureScope.Recipient,
        },
        T0,
      ),
    ).toBe(false);

    expect(
      ProjectSendingHealthUtil.isFailing(
        record(
          failing,
          { kind: ProjectSendingPart.Email, succeeded: true },
          at(1000),
        ),
        SMTP_CONFIG_SENDING_PARTS,
      ),
    ).toBe(false);
  });
});

describe("what a config remembers, read back", () => {
  test("keeps the parts it knows, each entry whole, and drops anything else", () => {
    const stored: JSONObject = {
      account: {
        lastSucceededAt: null,
        lastFailedAt: T0.toISOString(),
        failingSince: T0.toISOString(),
        lastFailure: "Authenticate",
        errorCode: 20003,
      },
      sms: "not an entry",
      somethingElse: { lastFailure: "?" },
    };

    const health: ProjectSendingHealth =
      ProjectSendingHealthUtil.readHealth(stored);

    expect(Object.keys(health)).toEqual([ProjectSendingPart.Account]);
    expect(health[ProjectSendingPart.Account]?.errorCode).toBe("20003");

    expect(
      ProjectSendingHealthUtil.readHealth(
        ProjectSendingHealthUtil.toJSON(health),
      ),
    ).toEqual(health);

    for (const nothing of [null, undefined, "text", [], 3]) {
      expect(ProjectSendingHealthUtil.readHealth(nothing)).toEqual({});
    }
  });

  test("Twilio's words, then its code, as OneUptime quotes Twilio elsewhere", () => {
    expect(
      ProjectSendingHealthUtil.getTwilioWords({
        lastFailure: "Authenticate",
        errorCode: "20003",
      }),
    ).toBe("Authenticate (Twilio error 20003)");
    expect(
      ProjectSendingHealthUtil.getTwilioWords({
        lastFailure: "The 'To' number is not valid.  ",
        errorCode: "21211",
      }),
    ).toBe("The 'To' number is not valid (Twilio error 21211)");
    expect(
      ProjectSendingHealthUtil.getTwilioWords({
        lastFailure: "connect ETIMEDOUT",
        errorCode: null,
      }),
    ).toBe("connect ETIMEDOUT");
    expect(
      ProjectSendingHealthUtil.getTwilioWords({
        lastFailure: null,
        errorCode: "20005",
      }),
    ).toBe("Twilio error 20005");
    expect(
      ProjectSendingHealthUtil.getTwilioWords({
        lastFailure: null,
        errorCode: null,
      }),
    ).toBe("");
  });
});
