import ProjectSendingHealthUtil, {
  ProjectSendingHealth,
  ProjectSendingOutcome,
  ProjectSendingPart,
  ProjectTwilioFailing,
  SMTP_CONFIG_SENDING_PARTS,
  TWILIO_CONFIG_SENDING_PARTS,
} from "../../../Types/ProjectSending/ProjectSendingHealth";
import ProjectTwilioFailureUtil from "../../../Types/ProjectSending/ProjectTwilioFailure";
import TwilioSendFailure from "../../../Types/CallAndSMS/TwilioSendFailure";
import TwilioConfig from "../../../Types/CallAndSMS/TwilioConfig";
import TwilioConfigJSON from "../../../Types/CallAndSMS/TwilioConfigJSON";
import { TwilioConfigUse } from "../../../Types/CallAndSMS/TwilioConfigUse";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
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

describe("whose problem a refusal Twilio gave is (#12941's rules)", () => {
  const restException: (status: number, code?: number) => Error = (
    status: number,
    code?: number,
  ): Error => {
    const error: Error & { status?: number; code?: number } = new Error(
      "Twilio refused it",
    );
    error.status = status;

    if (code !== undefined) {
      error.code = code;
    }

    return error;
  };

  test("credentials it does not accept, or an account it no longer serves: the account's", () => {
    for (const error of [
      restException(401, 20003),
      restException(401),
      restException(403, 20005),
    ]) {
      expect(ProjectTwilioFailureUtil.classify(error)).toMatchObject({
        scope: ServerSendingFailureScope.Server,
        isAccountWide: true,
      });
    }

    expect(
      ProjectTwilioFailureUtil.classify(restException(401, 20003)).errorCode,
    ).toBe("20003");
  });

  test("a number that is not one, or a person who opted out: that recipient's", () => {
    for (const code of [
      21211, 21214, 21217, 21408, 21608, 21610, 21612, 21614,
      // A call's own (#12941): a country the account may not call, a trial account's unverified number.
      21215,
      21219,
    ]) {
      expect(
        ProjectTwilioFailureUtil.classify(restException(400, code)),
      ).toMatchObject({
        scope: ServerSendingFailureScope.Recipient,
        isAccountWide: false,
        errorCode: String(code),
      });
    }
  });

  test("one that may pass by itself - slow down, Twilio's servers failing, no answer at all - only once it lasts", () => {
    const timeout: Error & { code?: string } = new Error("connect ETIMEDOUT");
    timeout.code = "ETIMEDOUT";

    for (const error of [
      restException(429, 20429),
      restException(400, 14107),
      restException(429),
      restException(500, 20500),
      restException(503),
      timeout,
      undefined,
    ]) {
      expect(ProjectTwilioFailureUtil.classify(error)).toMatchObject({
        scope: ServerSendingFailureScope.Throttled,
        isAccountWide: false,
      });
    }
  });

  test("reads whose a code is as the server's own account does (#12941)", () => {
    for (const code of [
      21211, 21214, 21215, 21217, 21219, 21408, 21608, 21610, 21612, 21614,
      20429, 14107, 20003, 20005, 21606, 21659, 30007,
    ]) {
      expect(
        ProjectTwilioFailureUtil.classify(restException(400, code)).scope,
      ).toBe(TwilioSendFailure.getScope(code));
    }
  });

  test("anything else - a code not listed - is the config's", () => {
    expect(
      ProjectTwilioFailureUtil.classify(restException(400, 21606)),
    ).toEqual({
      scope: ServerSendingFailureScope.Server,
      isAccountWide: false,
      errorCode: "21606",
    });
    expect(ProjectTwilioFailureUtil.classify(restException(404))).toEqual({
      scope: ServerSendingFailureScope.Server,
      isAccountWide: false,
      errorCode: undefined,
    });
  });
});

describe("a project's Twilio config on its way to the Notification service", () => {
  const CONFIG_ID: string = "12937000-0000-4000-8000-000000000001";

  const config: TwilioConfig = {
    accountSid: "AC00000000000000000000000000000001",
    authToken: "auth-token",
    primaryPhoneNumber: new Phone("+14155550100"),
    secondaryPhoneNumbers: [],
    projectCallSmsConfigId: new ObjectID(CONFIG_ID),
  };

  const overTheWire: (json: JSONObject) => unknown = (
    json: JSONObject,
  ): unknown => {
    return JSONFunctions.deserialize(
      JSON.parse(JSON.stringify({ customTwilioConfig: json })) as JSONObject,
    )["customTwilioConfig"];
  };

  test("carries which config it is, so how its sends go is written on it", () => {
    const json: JSONObject = TwilioConfigJSON.toJSON(config);

    expect(json["projectCallSmsConfigId"]).toBe(CONFIG_ID);
    expect(
      TwilioConfigJSON.fromJSON(
        overTheWire(json),
      )?.projectCallSmsConfigId?.toString(),
    ).toBe(CONFIG_ID);
  });

  test("the server's own account carries none, and an id that is not one is none - never a refused config", () => {
    expect(
      TwilioConfigJSON.toJSON({ ...config, projectCallSmsConfigId: undefined }),
    ).not.toHaveProperty("projectCallSmsConfigId");

    const read: TwilioConfig | undefined = TwilioConfigJSON.fromJSON(
      overTheWire({
        ...TwilioConfigJSON.toJSON(config),
        projectCallSmsConfigId: "not-an-id",
      }),
    );

    expect(read?.accountSid).toBe(config.accountSid);
    expect(read?.projectCallSmsConfigId).toBeUndefined();
  });
});
