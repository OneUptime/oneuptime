import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import {
  INSTALLATION_HEALTH_MASTER_ADMINS,
  MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS,
} from "../../../Types/ServerSetup/MasterAdminTwoFactor";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_ADMIN_PATHS,
  ServerSetupCheckId,
  ServerSetupFacts,
} from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * Master admins without two-factor authentication, on the Health page and
 * in npm run doctor (#12782): named by email, worth a look, and gone once
 * every master admin has turned it on. Said once: the setup checklist's
 * own line for the check stands aside for it. While the server requires it
 * of every master admin (#13125), it says so instead, naming nobody, and
 * only as worth knowing.
 */

function channel(name: ServerSendingChannel): ServerChannelStatus {
  return {
    channel: name,
    state: ServerSendingState.NotSetUp,
    hasWorked: false,
    lastWorkedAt: null,
    failingSince: null,
    lastFailure: null,
    setUpProblem: null,
  };
}

function facts(
  masterAdminsWithoutTwoFactor: ServerSetupFacts["masterAdminsWithoutTwoFactor"],
  isTwoFactorAuthRequiredOfMasterAdmins: boolean = false,
): InstallationHealthFacts {
  const setup: ServerSetupFacts = {
    isHttpsSetUp: true,
    areSignupsClosed: true,
    masterAdminsWithoutTwoFactor: masterAdminsWithoutTwoFactor,
    isTwoFactorAuthRequiredOfMasterAdmins:
      isTwoFactorAuthRequiredOfMasterAdmins,
    email: channel(ServerSendingChannel.Email),
    sms: channel(ServerSendingChannel.SMS),
    call: channel(ServerSendingChannel.Call),
    emailSentThrough: null,
    smsSentThrough: null,
    callSentThrough: null,
    globalProbes: null,
    updateChecks: { isDisabled: false, lastCheckedAt: null, lastFailure: null },
    lastBackup: null,
    hasScheduledBackups: false,
    isBrowserPushSetUp: false,
    hasAiProvider: false,
    hasSingleSignOn: false,
    choices: { choices: {}, hiddenBy: {} },
  };

  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: ServerSetupChecklistUtil.getAnswer({
      facts: setup,
      readerUserId: null,
    }),
  };
}

const aboutTwoFactor: (
  findings: Array<InstallationHealthFinding>,
) => Array<InstallationHealthFinding> = (
  findings: Array<InstallationHealthFinding>,
): Array<InstallationHealthFinding> => {
  return findings.filter((finding: InstallationHealthFinding): boolean => {
    return (
      finding.id === InstallationHealthFindingId.MasterAdminWithoutTwoFactor ||
      finding.id === `setup-${ServerSetupCheckId.MasterAdminTwoFactor}`
    );
  });
};

describe("master admins without two-factor authentication", () => {
  test("are named by email, worth a look, with where they turn it on", () => {
    const findings: Array<InstallationHealthFinding> = aboutTwoFactor(
      InstallationHealthUtil.evaluate(
        facts(["admin@example.com", "ops@example.com"]),
      ),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.MasterAdminWithoutTwoFactor,
      level: InstallationHealthLevel.Warn,
      title: "Two-factor authentication",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.MasterAdminWithoutTwoFactor
        ].words,
      values: { emails: "admin@example.com, ops@example.com" },
      plurals: {
        admins: { count: 2, ...INSTALLATION_HEALTH_MASTER_ADMINS },
      },
      adminPath: SERVER_SETUP_ADMIN_PATHS.users,
      sentence:
        "A password alone signs in 2 master admins: admin@example.com, ops@example.com. A master admin can change every setting of this server and manage every project and user, so a stolen password would be enough to take it over.",
    });
    expect(findings[0]?.fixSentence).toContain(
      "Each of them turns on two-factor authentication on their own profile",
    );
    // Or the server requires it of every master admin (#13125).
    expect(findings[0]?.fixSentence).toContain(
      "Or require it of every master admin in the Admin Dashboard, under Settings > Authentication, and each of them sets it up at their next sign-in.",
    );
  });

  test("one master admin is one", () => {
    expect(
      aboutTwoFactor(
        InstallationHealthUtil.evaluate(facts(["admin@example.com"])),
      )[0]?.sentence,
    ).toContain("A password alone signs in 1 master admin: admin@example.com.");
  });

  test("clears once every master admin has turned it on, and says nothing from a server that does not say", () => {
    expect(aboutTwoFactor(InstallationHealthUtil.evaluate(facts([])))).toEqual(
      [],
    );
    expect(
      aboutTwoFactor(InstallationHealthUtil.evaluate(facts(undefined))),
    ).toEqual([]);
  });

  test("says it could not read them, never that all is well, when they could not be read", () => {
    const findings: Array<InstallationHealthFinding> = aboutTwoFactor(
      InstallationHealthUtil.evaluate(facts(null)),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `setup-${ServerSetupCheckId.MasterAdminTwoFactor}`,
      level: InstallationHealthLevel.Warn,
      sentence:
        "Could not read which master admins have two-factor authentication on.",
    });
  });
});

describe("two-factor authentication required of every master admin (#13125)", () => {
  test("says so, naming nobody, only as worth knowing, while some have yet to set it up", () => {
    const findings: Array<InstallationHealthFinding> = aboutTwoFactor(
      InstallationHealthUtil.evaluate(
        facts(["admin@example.com", "ops@example.com"], true),
      ),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.MasterAdminWithoutTwoFactor,
      level: InstallationHealthLevel.Info,
      title: "Two-factor authentication",
      words: MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS.health,
      fix: MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS.healthFix,
      plurals: {
        admins: { count: 2, ...INSTALLATION_HEALTH_MASTER_ADMINS },
      },
      adminPath: SERVER_SETUP_ADMIN_PATHS.authentication,
      sentence:
        "Two-factor authentication is required of every master admin: OneUptime asks 2 master admins without it to set it up at their next sign-in.",
      fixSentence:
        "Nothing to do: each of them sets up an authenticator app or a security key when they next sign in, before they are let in. Master admins whose accounts single sign-on made, with a password OneUptime generated, are left out: their identity provider asks for the second factor.",
    });
    expect(findings[0]?.values).not.toHaveProperty("emails");
    expect(JSON.stringify(findings[0])).not.toContain("admin@example.com");
    expect(InstallationHealthUtil.needsAttention(findings[0]!)).toBe(false);
  });

  test("one master admin is one", () => {
    expect(
      aboutTwoFactor(
        InstallationHealthUtil.evaluate(facts(["admin@example.com"], true)),
      )[0]?.sentence,
    ).toContain("OneUptime asks 1 master admin without it");
  });

  test("says nothing once every master admin has set it up", () => {
    expect(
      aboutTwoFactor(InstallationHealthUtil.evaluate(facts([], true))),
    ).toEqual([]);
  });

  /*
   * Whom it could not read is listed among the facts the checklist could
   * not read (#12759); the requirement itself was read, and holds.
   */
  test("master admins it could not read: no warning, the requirement holds", () => {
    expect(
      aboutTwoFactor(InstallationHealthUtil.evaluate(facts(null, true))),
    ).toEqual([]);
  });

  test("turned off, it names them again, as a warning", () => {
    const findings: Array<InstallationHealthFinding> = aboutTwoFactor(
      InstallationHealthUtil.evaluate(facts(["admin@example.com"], false)),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      level: InstallationHealthLevel.Warn,
      values: { emails: "admin@example.com" },
    });
  });
});
