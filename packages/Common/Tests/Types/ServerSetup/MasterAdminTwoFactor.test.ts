import { describe, expect, test } from "@jest/globals";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import {
  MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS,
  MASTER_ADMINS_NAMED_LIMIT,
  readMasterAdminEmails,
} from "../../../Types/ServerSetup/MasterAdminTwoFactor";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_STATUS_WORDS,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupCheckTier,
  ServerSetupChecklistAnswer,
  ServerSetupFacts,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * Two-factor authentication for master admins, on the setup checklist
 * (#12782): recommended, done once every master admin who signs in with a
 * password has it on, naming the others by email, and failing - never
 * done - while they could not be read. Done, saying so and naming nobody,
 * while the server requires it of every master admin (#13125).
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
  isTwoFactorAuthRequiredOfMasterAdmins?: boolean,
): ServerSetupFacts {
  return {
    isHttpsSetUp: true,
    areSignupsClosed: true,
    masterAdminsWithoutTwoFactor: masterAdminsWithoutTwoFactor,
    ...(isTwoFactorAuthRequiredOfMasterAdmins === undefined
      ? {}
      : {
          isTwoFactorAuthRequiredOfMasterAdmins:
            isTwoFactorAuthRequiredOfMasterAdmins,
        }),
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
}

const checkOf: (
  value: ServerSetupFacts["masterAdminsWithoutTwoFactor"],
  isRequired?: boolean,
) => ServerSetupCheckResult | null = (
  value: ServerSetupFacts["masterAdminsWithoutTwoFactor"],
  isRequired?: boolean,
): ServerSetupCheckResult | null => {
  return ServerSetupChecklistUtil.getCheck(
    ServerSetupChecklistUtil.getAnswer({
      facts: facts(value, isRequired),
      readerUserId: null,
    }),
    ServerSetupCheckId.MasterAdminTwoFactor,
  );
};

describe("two-factor authentication for master admins", () => {
  test("is recommended, and open while a master admin signs in with a password alone, naming them", () => {
    const check: ServerSetupCheckResult | null = checkOf([
      "admin@example.com",
      "ops@example.com",
    ]);

    expect(check).toMatchObject({
      tier: ServerSetupCheckTier.Recommended,
      status: ServerSetupStatus.NotSetUp,
      isFinished: false,
      canChoose: null,
      masterAdminsWithoutTwoFactor: ["admin@example.com", "ops@example.com"],
    });
    expect(ServerSetupChecklistUtil.getStatusWords(check!)).toBe(
      SERVER_SETUP_STATUS_WORDS[ServerSetupCheckId.MasterAdminTwoFactor][
        ServerSetupStatus.NotSetUp
      ],
    );
  });

  test("is done once every master admin has it on, and names nobody", () => {
    const check: ServerSetupCheckResult | null = checkOf([]);

    expect(check?.status).toBe(ServerSetupStatus.Done);
    expect(check?.isFinished).toBe(true);
    expect(check).not.toHaveProperty("masterAdminsWithoutTwoFactor");
  });

  test("is failing, never done, while the master admins could not be read; left out by a server that does not say", () => {
    const unread: ServerSetupCheckResult | null = checkOf(null);

    expect(unread?.status).toBe(ServerSetupStatus.Failing);
    expect(unread?.isFinished).toBe(false);
    expect(checkOf(undefined)).toBe(null);
  });

  test("never makes the Dashboard's card come back: it is not required", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: facts(["admin@example.com"]),
        readerUserId: null,
      });

    expect(answer.openRequired).not.toContain(
      ServerSetupCheckId.MasterAdminTwoFactor,
    );
  });

  test("a browser reads the emails back on this check only, as strings, each once, at most the limit", () => {
    const many: Array<string> = Array.from(
      { length: MASTER_ADMINS_NAMED_LIMIT + 5 },
      (_: unknown, index: number): string => {
        return `admin${index}@example.com`;
      },
    );

    expect(
      readMasterAdminEmails([" a@example.com ", 7, "a@example.com", ""]),
    ).toEqual(["a@example.com"]);
    expect(readMasterAdminEmails(many)).toHaveLength(MASTER_ADMINS_NAMED_LIMIT);
    expect(readMasterAdminEmails("a@example.com")).toEqual([]);

    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(
          JSON.stringify(
            ServerSetupChecklistUtil.getAnswer({
              facts: facts(["admin@example.com"]),
              readerUserId: null,
            }),
          ),
        ),
      );

    expect(
      read &&
        ServerSetupChecklistUtil.getCheck(
          read,
          ServerSetupCheckId.MasterAdminTwoFactor,
        )?.masterAdminsWithoutTwoFactor,
    ).toEqual(["admin@example.com"]);
    expect(
      read &&
        ServerSetupChecklistUtil.getCheck(read, ServerSetupCheckId.Signups),
    ).not.toHaveProperty("masterAdminsWithoutTwoFactor");
  });
});

describe("two-factor authentication required of every master admin (#13125)", () => {
  test("is done, says so, and names nobody, though some have yet to set it up", () => {
    const check: ServerSetupCheckResult | null = checkOf(
      ["admin@example.com", "ops@example.com"],
      true,
    );

    expect(check).toMatchObject({
      tier: ServerSetupCheckTier.Recommended,
      status: ServerSetupStatus.Done,
      isFinished: true,
      isRequiredOfMasterAdmins: true,
      masterAdminsYetToSetUpCount: 2,
    });
    expect(check).not.toHaveProperty("masterAdminsWithoutTwoFactor");
    expect(ServerSetupChecklistUtil.getStatusWords(check!)).toBe(
      MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS.checklist,
    );
    expect(ServerSetupChecklistUtil.getStatusWords(check!)).not.toContain(
      "admin@example.com",
    );
  });

  test("counts nobody once every master admin has set it up, or while they could not be read", () => {
    for (const value of [[], null]) {
      const check: ServerSetupCheckResult | null = checkOf(value, true);

      expect(check?.status).toBe(ServerSetupStatus.Done);
      expect(check?.isRequiredOfMasterAdmins).toBe(true);
      expect(check).not.toHaveProperty("masterAdminsYetToSetUpCount");
    }
  });

  test("turned off, the check names them again", () => {
    const check: ServerSetupCheckResult | null = checkOf(
      ["admin@example.com"],
      false,
    );

    expect(check?.status).toBe(ServerSetupStatus.NotSetUp);
    expect(check?.masterAdminsWithoutTwoFactor).toEqual(["admin@example.com"]);
    expect(check).not.toHaveProperty("isRequiredOfMasterAdmins");
    expect(ServerSetupChecklistUtil.getStatusWords(check!)).toBe(
      SERVER_SETUP_STATUS_WORDS[ServerSetupCheckId.MasterAdminTwoFactor][
        ServerSetupStatus.NotSetUp
      ],
    );
  });

  test("a browser reads it back on this check only, and a count it cannot trust as none", () => {
    const answer: ServerSetupChecklistAnswer =
      ServerSetupChecklistUtil.getAnswer({
        facts: facts(["admin@example.com"], true),
        readerUserId: null,
      });
    const read: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(
      read &&
        ServerSetupChecklistUtil.getCheck(
          read,
          ServerSetupCheckId.MasterAdminTwoFactor,
        ),
    ).toMatchObject({
      status: ServerSetupStatus.Done,
      isRequiredOfMasterAdmins: true,
      masterAdminsYetToSetUpCount: 1,
    });

    const sent: Record<string, unknown> = JSON.parse(JSON.stringify(answer));
    const rows: Array<Record<string, unknown>> = sent["checks"] as Array<
      Record<string, unknown>
    >;

    for (const row of rows) {
      row["isRequiredOfMasterAdmins"] = true;

      if (row["id"] === ServerSetupCheckId.MasterAdminTwoFactor) {
        row["masterAdminsYetToSetUpCount"] = "many";
      }
    }

    const tampered: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(sent);

    expect(
      tampered &&
        ServerSetupChecklistUtil.getCheck(
          tampered,
          ServerSetupCheckId.MasterAdminTwoFactor,
        ),
    ).not.toHaveProperty("masterAdminsYetToSetUpCount");
    expect(
      tampered &&
        ServerSetupChecklistUtil.getCheck(tampered, ServerSetupCheckId.Signups),
    ).not.toHaveProperty("isRequiredOfMasterAdmins");
  });
});
