import OnCallReadinessService, {
  ReadinessMethod,
  ReadinessMethodType,
  ReadinessStatus,
  ResponderSource,
  UserReadiness,
} from "../../../Server/Services/OnCallReadinessService";
import { toResponderFact } from "../../../Server/Services/SetupHealthService";
import User from "../../../Models/DatabaseModels/User";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import {
  ON_CALL_METHODS_UNDELIVERED_READINESS_REASON,
  OnCallMethodUndelivered,
} from "../../../Types/OnCallDutyPolicy/OnCallMethodDelivery";
import { hasNotificationSetupToFinish } from "../../../Types/OnCallDutyPolicy/NotificationSetupToFinish";
import {
  getResponderFindings,
  SetupHealthCheck,
  SetupHealthFinding,
  SetupHealthResponderReason,
} from "../../../Types/SetupHealth/SetupHealth";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * READINESS, WHEN A RESPONDER'S RECENT PAGES WERE NOT DELIVERED (#12946).
 *
 * Ana's only method is a verified SMS number, and her last 3 SMS pages
 * ended undelivered (OnCallMethodDelivery). Readiness used to call her
 * Ready. It now says nothing reaches her, and why, with the code - and
 * Setup health lists her, as it lists everyone readiness says nothing
 * reaches. Somebody with another method that still gets their pages is
 * reachable, with a sentence about the method that does not. Nothing of
 * it changes who is paged: the runtime still sends to the number, and the
 * next page delivered to it makes her Ready again.
 */

interface SeverityRef {
  id: ObjectID;
  name: string;
}

interface ProjectSettings {
  isFallbackDisabled: boolean;
  enableSmsNotifications: boolean;
  enableCallNotifications: boolean;
  enableWhatsAppNotifications: boolean;
  enableTelegramNotifications: boolean;
  customChannels: Array<unknown>;
  isPushTurnedOffOnServer?: boolean | undefined;
}

interface Internals {
  buildUserReadiness: (
    user: User,
    attachment: { sources: Set<ResponderSource>; teamIds: Set<string> },
    userIdString: string,
    inputs: {
      users: Array<User>;
      methodsByUserId: Map<string, Array<ReadinessMethod>>;
      coverageByKey: Map<string, unknown>;
      incidentSeverities: Array<SeverityRef>;
      alertSeverities: Array<SeverityRef>;
      projectSettings: ProjectSettings;
      undeliveredByMethodId?: Map<string, OnCallMethodUndelivered> | undefined;
    },
    teamFacts: { names: Map<string, string>; createdAt: Map<string, Date> },
    isProjectMember: boolean,
  ) => UserReadiness;
}

function internals(): Internals {
  return OnCallReadinessService as unknown as Internals;
}

function settings(
  switchedOff: Array<ReadinessMethodType> = [],
): ProjectSettings {
  return {
    isFallbackDisabled: false,
    enableSmsNotifications: !switchedOff.includes(ReadinessMethodType.SMS),
    enableCallNotifications: !switchedOff.includes(ReadinessMethodType.Call),
    enableWhatsAppNotifications: !switchedOff.includes(
      ReadinessMethodType.WhatsApp,
    ),
    enableTelegramNotifications: !switchedOff.includes(
      ReadinessMethodType.Telegram,
    ),
    customChannels: [],
  };
}

function method(
  methodType: ReadinessMethodType,
  maskedIdentifier: string,
): ReadinessMethod {
  return {
    methodId: ObjectID.generate(),
    methodType: methodType,
    maskedIdentifier: maskedIdentifier,
    isVerified: true,
  };
}

const SMS_PAGES_UNDELIVERED: OnCallMethodUndelivered = {
  pageCount: 3,
  codes: ["30005"],
};

const SMS_REASON: string =
  "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio error 30005: The number is unknown and may no longer exist)";

function ana(): User {
  const row: User = new User();
  row._id = ObjectID.generate().toString();
  row.name = new Name("Ana Lopez");
  row.email = new Email("ana@example.com");
  return row;
}

function readinessOf(data: {
  methods: Array<ReadinessMethod>;
  undelivered?: Array<ReadinessMethod>;
  projectSettings?: ProjectSettings;
  severities?: Array<SeverityRef>;
  coverageByKey?: Map<string, unknown>;
  isProjectMember?: boolean;
}): UserReadiness {
  const user: User = ana();
  const undeliveredByMethodId: Map<string, OnCallMethodUndelivered> = new Map(
    (data.undelivered || []).map(
      (each: ReadinessMethod): [string, OnCallMethodUndelivered] => {
        return [each.methodId.toString().toLowerCase(), SMS_PAGES_UNDELIVERED];
      },
    ),
  );

  return internals().buildUserReadiness(
    user,
    { sources: new Set([ResponderSource.Direct]), teamIds: new Set() },
    user.id!.toString(),
    {
      users: [user],
      methodsByUserId: new Map([[user.id!.toString(), data.methods]]),
      coverageByKey: data.coverageByKey || new Map(),
      incidentSeverities: data.severities || [],
      alertSeverities: [],
      projectSettings: data.projectSettings || settings(),
      undeliveredByMethodId: undeliveredByMethodId,
    },
    { names: new Map(), createdAt: new Map() },
    data.isProjectMember ?? true,
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the issue's case: Ana's only method is an SMS number whose last 3 SMS were undelivered", () => {
  test("she is Unreachable, and readiness says why, with the code", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms],
      undelivered: [sms],
    });

    expect(readiness.status).toBe(ReadinessStatus.NotReachable);
    expect(readiness.reasons).toEqual([
      ON_CALL_METHODS_UNDELIVERED_READINESS_REASON,
      SMS_REASON,
    ]);
    expect(readiness.methods).toEqual([{ ...sms, isUndelivered: true }]);
  });

  test("Setup health lists her, as somebody pages do not reach for it", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms],
      undelivered: [sms],
    });

    const findings: Array<SetupHealthFinding> = getResponderFindings({
      responders: [toResponderFact(readiness)],
    } as never);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.check).toBe(SetupHealthCheck.ResponderCannotBePaged);
    expect(findings[0]!.reason).toBe(
      SetupHealthResponderReason.PagesNotDelivered,
    );
  });

  test("she has her setup to finish: the bell asks her", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );

    expect(
      hasNotificationSetupToFinish(
        readinessOf({ methods: [sms], undelivered: [sms] }),
      ),
    ).toBe(true);
  });

  test("an SMS delivered since - nothing undelivered read - and she is Ready again", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const readiness: UserReadiness = readinessOf({ methods: [sms] });

    expect(readiness.status).toBe(ReadinessStatus.Ready);
    expect(readiness.reasons).toEqual([]);
    expect(readiness.methods).toEqual([sms]);
    expect("isUndelivered" in readiness.methods[0]!).toBe(false);
  });
});

describe("somebody another method still reaches", () => {
  test("is reachable, with a sentence about the method that is not", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const email: ReadinessMethod = method(
      ReadinessMethodType.Email,
      "a•••@example.com",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms, email],
      undelivered: [sms],
    });

    expect(readiness.status).toBe(ReadinessStatus.PartiallyReady);
    expect(readiness.reasons).toEqual([SMS_REASON]);
    expect(readiness.methods).toEqual([{ ...sms, isUndelivered: true }, email]);
  });

  test("with rule gaps too: the method first, then the gaps, whose fallback still names the channel pages go to", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const call: ReadinessMethod = method(
      ReadinessMethodType.Call,
      "+1 •••• 7310",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms, call],
      undelivered: [sms],
      severities: [{ id: ObjectID.generate(), name: "Critical" }],
    });

    expect(readiness.status).toBe(ReadinessStatus.PartiallyReady);
    expect(readiness.reasons[0]).toBe(SMS_REASON);
    expect(readiness.reasons.length).toBeGreaterThan(1);
    /*
     * With no free channel, the fallback pages by SMS before a call - and
     * it still does: the number is still sent to, so the sentence says so.
     */
    expect(readiness.reasons.slice(1).join(" ")).toContain(
      "pages fall back to SMS",
    );
    expect(
      readiness.coverage.some((cell: { ruleType: NotificationRuleType }) => {
        return Boolean(cell.ruleType);
      }),
    ).toBe(true);
  });

  test("Setup health does not list somebody pages still reach", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const email: ReadinessMethod = method(
      ReadinessMethodType.Email,
      "a•••@example.com",
    );

    expect(
      getResponderFindings({
        responders: [
          toResponderFact(
            readinessOf({ methods: [sms, email], undelivered: [sms] }),
          ),
        ],
      } as never),
    ).toEqual([]);
  });
});

describe("with the project's channel switches", () => {
  test("a method undelivered and the rest switched off: both are said, and the switch's sentence says the others", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const call: ReadinessMethod = method(
      ReadinessMethodType.Call,
      "+1 •••• 4821",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms, call],
      undelivered: [sms],
      projectSettings: settings([ReadinessMethodType.Call]),
    });

    expect(readiness.status).toBe(ReadinessStatus.NotReachable);
    expect(readiness.reasons[0]).toBe(
      ON_CALL_METHODS_UNDELIVERED_READINESS_REASON,
    );
    expect(readiness.reasons[1]).toBe(SMS_REASON);
    expect(readiness.reasons[2]).toMatch(
      /^Every other method they have verified is on Call, and this project has that channel switched off - /,
    );
  });

  test("a method on a channel the project switched off is said to be off, never undelivered", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms],
      undelivered: [sms],
      projectSettings: settings([ReadinessMethodType.SMS]),
    });

    expect(readiness.status).toBe(ReadinessStatus.NotReachable);
    expect(readiness.reasons[0]).toBe(
      "No usable notification method - cannot be paged",
    );
    expect(readiness.reasons.join(" ")).not.toContain("were not delivered");
    expect(readiness.methods).toEqual([sms]);
  });
});

describe("what comes before it", () => {
  test("somebody who is not a member is said to be that, whatever became of their pages", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const readiness: UserReadiness = readinessOf({
      methods: [sms],
      undelivered: [sms],
      isProjectMember: false,
    });

    expect(readiness.status).toBe(ReadinessStatus.NotReachable);
    expect(readiness.reasons.join(" ")).not.toContain("were not delivered");
    expect(toResponderFact(readiness).reason).toBe(
      SetupHealthResponderReason.NotAMember,
    );
  });

  test("an answer read without what became of the pages reads as it always did", () => {
    const sms: ReadinessMethod = method(
      ReadinessMethodType.SMS,
      "+1 •••• 4821",
    );
    const user: User = ana();
    const readiness: UserReadiness = internals().buildUserReadiness(
      user,
      { sources: new Set([ResponderSource.Direct]), teamIds: new Set() },
      user.id!.toString(),
      {
        users: [user],
        methodsByUserId: new Map([[user.id!.toString(), [sms]]]),
        coverageByKey: new Map(),
        incidentSeverities: [],
        alertSeverities: [],
        projectSettings: settings(),
      },
      { names: new Map(), createdAt: new Map() },
      true,
    );

    expect(readiness.status).toBe(ReadinessStatus.Ready);
  });
});
