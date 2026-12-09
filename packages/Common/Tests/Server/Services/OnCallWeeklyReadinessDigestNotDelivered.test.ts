import {
  ReadinessMethod,
  ReadinessMethodType,
  ReadinessStatus,
  ResponderSource,
  UserReadiness,
} from "../../../Server/Services/OnCallReadinessService";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";
import {
  ProjectDigest,
  buildProjectDigest,
} from "../../../../App/FeatureSet/Workers/Jobs/OnCallDutyPolicy/WeeklyReadinessDigest";

/*
 * THE WEEKLY READINESS EMAIL, FOR SOMEBODY WHOSE LAST PAGES WERE NOT
 * DELIVERED (#12946).
 *
 * Readiness counts a method whose last pages all failed for a reason that is
 * the recipient's as reaching nobody: somebody with another method is Needs
 * setup for it, with no gap. "Reachable, but with gaps" and its sentence
 * about rules would be false of them, so they have a group of their own.
 */

// The job registers itself on import (ts-jest hoists this): nothing here runs it.
jest.mock("../../../../App/FeatureSet/Workers/Utils/Cron", () => {
  return { __esModule: true, default: jest.fn() };
});

const SMS: ReadinessMethod = {
  methodId: new ObjectID("c0000000-0000-4000-8000-000000000041"),
  methodType: ReadinessMethodType.SMS,
  maskedIdentifier: "+1 •••• 4821",
  isVerified: true,
};

const EMAIL: ReadinessMethod = {
  methodId: new ObjectID("c0000000-0000-4000-8000-000000000001"),
  methodType: ReadinessMethodType.Email,
  maskedIdentifier: "a•••@example.com",
  isVerified: true,
};

const SMS_REASON: string =
  "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio error 30003: The phone is off or out of reach)";

const responder: (data: {
  name: string;
  hasGap: boolean;
  isSmsUndelivered: boolean;
}) => UserReadiness = (data: {
  name: string;
  hasGap: boolean;
  isSmsUndelivered: boolean;
}): UserReadiness => {
  return {
    userId: ObjectID.generate(),
    userName: data.name,
    userEmail: `${data.name.toLowerCase()}@example.com`,
    status: ReadinessStatus.PartiallyReady,
    methods: [
      data.isSmsUndelivered ? { ...SMS, isUndelivered: true } : SMS,
      EMAIL,
    ],
    coverage: [
      {
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
        severityId: ObjectID.generate(),
        severityName: "Critical",
        hasRule: !data.hasGap,
        isOptOut: false,
      },
    ],
    reasons: [
      ...(data.isSmsUndelivered ? [SMS_REASON] : []),
      ...(data.hasGap ? ["No rules for Critical incidents"] : []),
    ],
    reachedVia: [ResponderSource.Direct],
    teams: [],
  };
};

const digestOf: (partiallyReady: Array<UserReadiness>) => ProjectDigest = (
  partiallyReady: Array<UserReadiness>,
): ProjectDigest => {
  return buildProjectDigest({
    projectName: "Acme Production",
    notReachable: [],
    partiallyReady: partiallyReady,
    isFallbackEnabled: true,
    isTruncated: false,
    readinessLink: "https://oneuptime.example.com/readiness",
  });
};

describe("somebody reachable whose last pages to one method were not delivered", () => {
  test("is in a group of their own, with their reason, and the subject says it", () => {
    const digest: ProjectDigest = digestOf([
      responder({ name: "Ana", hasGap: false, isSmsUndelivered: true }),
    ]);

    expect(digest.messageHtml).toContain(
      "<b>Reachable, but their last pages were not delivered (1)</b>",
    );
    expect(digest.messageHtml).toContain(SMS_REASON);
    expect(digest.messageHtml).not.toContain("Reachable, but with gaps");
    expect(digest.messageHtml).not.toContain("no notification rule");
    expect(digest.subject).toBe(
      "The last pages to 1 on-call responder in Acme Production were not delivered",
    );
  });

  test("with a gap too, is with the gaps, their reasons saying the rest", () => {
    const digest: ProjectDigest = digestOf([
      responder({ name: "Ana", hasGap: true, isSmsUndelivered: true }),
      responder({ name: "Bo", hasGap: false, isSmsUndelivered: true }),
    ]);

    expect(digest.messageHtml).toContain("Reachable, but with gaps (1)");
    expect(digest.messageHtml).toContain(
      "Reachable, but their last pages were not delivered (1)",
    );
    // The subject leads with the gaps, and counts only them.
    expect(digest.subject).toBe(
      "1 on-call responder in Acme Production has gaps in their notification rules",
    );
  });

  test("somebody with gaps only reads as they always did", () => {
    const digest: ProjectDigest = digestOf([
      responder({ name: "Ana", hasGap: true, isSmsUndelivered: false }),
      responder({ name: "Bo", hasGap: true, isSmsUndelivered: false }),
    ]);

    expect(digest.messageHtml).toContain("Reachable, but with gaps (2)");
    expect(digest.messageHtml).not.toContain("were not delivered");
    expect(digest.subject).toBe(
      "2 on-call responders in Acme Production have gaps in their notification rules",
    );
  });
});
