import {
  SETUP_HEALTH_CHECK_ORDER,
  SETUP_HEALTH_WORDS,
  SetupHealthCheck,
  SetupHealthFacts,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthLevel,
  SetupHealthProjectSenderFact,
  SetupHealthReadable,
  SetupHealthRecordKind,
  getProjectSenderFindings,
  getSetupHealthFindings,
  redactSetupHealthFindings,
} from "../../../Types/SetupHealth/SetupHealth";
import { ProjectTwilioFailing } from "../../../Types/ProjectSending/ProjectSendingHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER THAT FAILS, IN SETUP HEALTH
 * (#12937).
 *
 * On-call SMS and calls go through the project's default Twilio config and
 * never fall back to the server's own account, and a status page's email
 * through the mail server it names: so one that fails is a finding that
 * pages will not arrive, naming it, since when, and - for the project's
 * owners and admins only - what Twilio or the mail server said.
 */

const PROJECT: string = "12937000-0000-4000-8000-0000000000a1";
const NOW: string = "2026-12-04T10:00:00.000Z";
const FAILING_SINCE: string = "2026-12-04T09:12:00.000Z";
const TWILIO_CONFIG: string = "12937000-0000-4000-8000-000000000001";
const SMTP_CONFIG: string = "12937000-0000-4000-8000-000000000002";

function facts(overrides: Partial<SetupHealthFacts> = {}): SetupHealthFacts {
  return {
    projectId: PROJECT,
    now: NOW,
    chains: [],
    channels: null,
    policies: [],
    policyIdsRunByRules: [],
    responders: [],
    schedules: [],
    balance: null,
    serverCanSendEmail: null,
    monitors: [],
    statusPages: [],
    statusPageDomains: [],
    owners: null,
    workspaces: [],
    telemetry: null,
    ingestionKeys: [],
    ...overrides,
  };
}

const twilioSender: SetupHealthProjectSenderFact = {
  id: TWILIO_CONFIG,
  name: "On-call Twilio",
  kind: SetupHealthRecordKind.ProjectCallSMSConfig,
  failing: ProjectTwilioFailing.SmsAndCalls,
  failingSince: FAILING_SINCE,
  lastFailure: "Authenticate",
  errorCode: "20003",
};

const smtpSender: SetupHealthProjectSenderFact = {
  id: SMTP_CONFIG,
  name: "Status page mail",
  kind: SetupHealthRecordKind.ProjectSmtpConfig,
  failing: "",
  failingSince: FAILING_SINCE,
  lastFailure: "535 5.7.8 Authentication credentials invalid",
  errorCode: null,
};

function readable(
  overrides: Partial<SetupHealthReadable> = {},
): SetupHealthReadable {
  return {
    monitorIds: new Set<string>(),
    policyIds: new Set<string>(),
    scheduleIds: new Set<string>(),
    statusPageIds: new Set<string>(),
    ingestionKeyIds: new Set<string>(),
    canReadResponders: false,
    ...overrides,
  };
}

describe("a project's own Twilio config that fails", () => {
  test("is a finding that pages will not arrive, naming the config and since when, with Twilio's words and code", () => {
    const findings: Array<SetupHealthFinding> = getProjectSenderFindings(
      facts({ projectSenders: [twilioSender] }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.ProjectTwilioConfigFailing,
      level: SetupHealthLevel.PagesWillNotArrive,
      record: {
        kind: SetupHealthRecordKind.ProjectCallSMSConfig,
        id: TWILIO_CONFIG,
        name: "On-call Twilio",
      },
      reason: ProjectTwilioFailing.SmsAndCalls,
      fix: SetupHealthFix.ProjectTwilioConfigs,
      words:
        SETUP_HEALTH_WORDS.projectTwilioConfigFailing[
          ProjectTwilioFailing.SmsAndCalls
        ],
      values: { config: "On-call Twilio", time: "2026-12-04 09:12 UTC" },
      startsAt: FAILING_SINCE,
      details: "Authenticate (Twilio error 20003)",
      sentence:
        "SMS and calls through Twilio config On-call Twilio have failed since 2026-12-04 09:12 UTC, so the pages sent through it don't arrive.",
    });
  });

  test("says what of it fails: SMS alone, or calls alone", () => {
    for (const failing of [
      ProjectTwilioFailing.Sms,
      ProjectTwilioFailing.Calls,
    ]) {
      const finding: SetupHealthFinding = getProjectSenderFindings(
        facts({ projectSenders: [{ ...twilioSender, failing: failing }] }),
      )[0]!;

      expect(finding.words).toBe(
        SETUP_HEALTH_WORDS.projectTwilioConfigFailing[failing],
      );
      expect(finding.reason).toBe(failing);
    }

    // The same finding whatever fails, so a dismissal holds through a change.
    const smsOnly: SetupHealthFinding = getProjectSenderFindings(
      facts({
        projectSenders: [
          { ...twilioSender, failing: ProjectTwilioFailing.Sms },
        ],
      }),
    )[0]!;

    expect(smsOnly.key).toBe(
      getProjectSenderFindings(facts({ projectSenders: [twilioSender] }))[0]!
        .key,
    );
  });

  test("is said first, with what the server cannot send", () => {
    expect(
      SETUP_HEALTH_CHECK_ORDER.indexOf(
        SetupHealthCheck.ProjectTwilioConfigFailing,
      ),
    ).toBe(
      SETUP_HEALTH_CHECK_ORDER.indexOf(SetupHealthCheck.ServerCannotSend) + 1,
    );

    const all: Array<SetupHealthFinding> = getSetupHealthFindings(
      facts({
        projectSenders: [smtpSender, twilioSender],
        owners: { ownerCount: 1, memberCount: 3 },
      }),
    );

    expect(
      all.map((finding: SetupHealthFinding): SetupHealthCheck => {
        return finding.check;
      }),
    ).toEqual([
      SetupHealthCheck.ProjectTwilioConfigFailing,
      SetupHealthCheck.ProjectSmtpConfigFailing,
      SetupHealthCheck.OneOwner,
    ]);
  });

  test("a project whose own senders all work, or that has none, has no such finding", () => {
    expect(getProjectSenderFindings(facts())).toEqual([]);
    expect(getProjectSenderFindings(facts({ projectSenders: [] }))).toEqual([]);
  });
});

describe("a project's own mail server that fails", () => {
  test("is a finding that pages will not arrive, in the mail server's words", () => {
    expect(
      getProjectSenderFindings(facts({ projectSenders: [smtpSender] }))[0],
    ).toMatchObject({
      check: SetupHealthCheck.ProjectSmtpConfigFailing,
      level: SetupHealthLevel.PagesWillNotArrive,
      record: {
        kind: SetupHealthRecordKind.ProjectSmtpConfig,
        id: SMTP_CONFIG,
        name: "Status page mail",
      },
      fix: SetupHealthFix.ProjectSmtpConfigs,
      details: "535 5.7.8 Authentication credentials invalid",
      sentence:
        "Email through SMTP config Status page mail has failed since 2026-12-04 09:12 UTC, so the status page emails sent through it don't arrive.",
    });
  });
});

describe("who sees it", () => {
  const all: Array<SetupHealthFinding> = getSetupHealthFindings(
    facts({ projectSenders: [twilioSender, smtpSender] }),
  );

  test("whoever may read the config sees that it fails; only its owners and admins read what the provider said", () => {
    const member: Array<SetupHealthFinding> = redactSetupHealthFindings(
      all,
      readable({
        projectCallSmsConfigIds: new Set<string>([TWILIO_CONFIG]),
        projectSmtpConfigIds: new Set<string>([SMTP_CONFIG]),
      }),
    );

    expect(member).toHaveLength(2);

    for (const finding of member) {
      expect(finding).not.toHaveProperty("details");
      expect(JSON.stringify(finding)).not.toContain("Authenticate");
      expect(JSON.stringify(finding)).not.toContain("535");
    }

    const admin: Array<SetupHealthFinding> = redactSetupHealthFindings(
      all,
      readable({
        projectCallSmsConfigIds: new Set<string>([TWILIO_CONFIG]),
        projectSmtpConfigIds: new Set<string>([SMTP_CONFIG]),
        detailIds: new Set<string>([TWILIO_CONFIG, SMTP_CONFIG]),
      }),
    );

    expect(
      admin.map((finding: SetupHealthFinding): string | undefined => {
        return finding.details;
      }),
    ).toEqual([
      "Authenticate (Twilio error 20003)",
      "535 5.7.8 Authentication credentials invalid",
    ]);
  });

  test("someone who may not read the configs sees neither finding", () => {
    expect(redactSetupHealthFindings(all, readable())).toEqual([]);
  });
});
