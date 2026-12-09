import DatabaseConfig from "../../../Server/DatabaseConfig";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import MailService from "../../../Server/Services/MailService";
import OnCallReadinessService, {
  ReadinessMethod,
  ReadinessMethodType,
  ReadinessStatus,
  ResponderSource,
  UserReadiness,
} from "../../../Server/Services/OnCallReadinessService";
import { OnCallSetupReminderService } from "../../../Server/Services/OnCallSetupReminderService";
import ProjectService from "../../../Server/Services/ProjectService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import logger from "../../../Server/Utils/Logger";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import URL from "../../../Types/API/URL";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE SETUP REMINDER, FOR SOMEBODY WHOSE LAST PAGES WERE NOT DELIVERED
 * (#12946).
 *
 * Reachable, with a rule for every severity, Needs setup only because the
 * last pages sent to one of their methods were not delivered: the mail's
 * opening sentence about rules would be false of them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const USER_A: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");

const SMS_REASON: string =
  "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio error 30003: The phone is off or out of reach)";

const SMS: ReadinessMethod = {
  methodId: new ObjectID("c0000000-0000-4000-8000-000000000041"),
  methodType: ReadinessMethodType.SMS,
  maskedIdentifier: "+1 •••• 4821",
  isVerified: true,
};

const EMAIL: ReadinessMethod = {
  methodId: new ObjectID("c0000000-0000-4000-8000-000000000001"),
  methodType: ReadinessMethodType.Email,
  maskedIdentifier: "j•••@example.com",
  isVerified: true,
};

const readiness: (data: { hasGap: boolean }) => UserReadiness = (data: {
  hasGap: boolean;
}): UserReadiness => {
  return {
    userId: USER_A,
    userName: "Jane Responder",
    userEmail: "jane@example.com",
    status: ReadinessStatus.PartiallyReady,
    methods: [{ ...SMS, isUndelivered: true }, EMAIL],
    coverage: [
      {
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
        severityId: ObjectID.generate(),
        severityName: "Sev1",
        hasRule: !data.hasGap,
        isOptOut: false,
      },
    ],
    reasons: [SMS_REASON],
    reachedVia: [ResponderSource.Direct],
    teams: [],
  };
};

let sentMessages: Array<string> = [];

const remind: (one: UserReadiness) => Promise<string> = async (
  one: UserReadiness,
): Promise<string> => {
  jest
    .spyOn(OnCallReadinessService, "getReadinessForUsers")
    .mockResolvedValue([one] as never);

  await new OnCallSetupReminderService().sendSetupReminders({
    projectId: PROJECT_ID,
    userIds: [USER_A],
  });

  expect(sentMessages).toHaveLength(1);

  return sentMessages[0]!;
};

beforeEach(() => {
  jest.restoreAllMocks();
  sentMessages = [];

  jest.spyOn(logger, "error").mockImplementation((): void => {});
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
  jest
    .spyOn(ProjectService, "findOneById")
    .mockResolvedValue({ id: PROJECT_ID, name: "Acme Payments" } as never);
  jest.spyOn(TeamMemberService, "findBy").mockResolvedValue([] as never);
  jest
    .spyOn(DatabaseConfig, "getDashboardUrl")
    .mockResolvedValue(
      new URL(Protocol.HTTPS, new Hostname("oneuptime.example.com")) as never,
    );
  jest
    .spyOn(MailService, "sendMail")
    .mockImplementation((mail: unknown): Promise<HTTPResponse<never>> => {
      sentMessages.push(
        (mail as { vars: Record<string, string> }).vars["message"] || "",
      );
      return Promise.resolve(new HTTPResponse(200, {}, {}) as never);
    });
  jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockResolvedValue(true as never);
  jest.spyOn(GlobalCache, "deleteKeyIfValue").mockResolvedValue(true as never);
});

describe("a reminder to somebody whose last pages to one method were not delivered", () => {
  test("says so, not that pages have no rule, names the method, and links to their methods", async () => {
    const message: string = await remind(readiness({ hasGap: false }));

    expect(message).toContain(
      "You are on an on-call rotation in Acme Payments. We can reach you, but the last pages we sent to one of your methods were not delivered.",
    );
    expect(message).not.toContain("no notification rule of yours");
    expect(message).toContain(SMS_REASON);
    expect(message).toContain(
      `/${PROJECT_ID.toString()}/user-settings/notification-methods`,
    );
  });

  test("with a gap too, it opens on the gap, as it always did", async () => {
    const message: string = await remind(readiness({ hasGap: true }));

    expect(message).toContain(
      "We can reach you, but not for everything - some pages have no notification rule of yours to follow.",
    );
  });
});
