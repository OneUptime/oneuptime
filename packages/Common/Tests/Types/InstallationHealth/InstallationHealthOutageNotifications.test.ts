import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import ServerAlertReachUtil, {
  ServerAlertReach,
} from "../../../Types/ServerSending/ServerAlertReach";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_ADMIN_PATHS,
  ServerSetupCheckId,
  ServerSetupChoiceKind,
  ServerSetupFacts,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, test } from "@jest/globals";

/*
 * OUTAGE NOTIFICATIONS THAT REACH NOBODY, ON ONEUPTIME HEALTH (#12787).
 *
 * On a stock self-hosted server push was on but reached no device - no
 * master admin had signed in to the OneUptime app - no number was texted,
 * and the Admin Notification Email was empty: the feature looked set up
 * and told nobody when the server's email stopped. OneUptime Health - and
 * so `npm run doctor` - now says so, with the fix, until a master admin
 * signs in to the app or a number to text is given:
 *
 *   - worth a look, as the Server Setup step it reads is recommended;
 *   - gone once push reaches a device, or an SMS goes to the number;
 *   - nothing while who they reach could not be read, or once an admin
 *     marked the step as not needed.
 */

const EARLIER: string = "2026-11-10T09:30:00.000Z";

function channel(
  name: ServerSendingChannel,
  state: ServerSendingState = ServerSendingState.Working,
): ServerChannelStatus {
  return {
    channel: name,
    state: state,
    hasWorked: state === ServerSendingState.Working,
    lastWorkedAt: state === ServerSendingState.Working ? EARLIER : null,
    failingSince: null,
    lastFailure: null,
    setUpProblem: null,
  };
}

// Whom outage notifications reach, from what master admins did.
function reach(data: {
  devices?: number;
  smsNumber?: string | null;
  isPushOn?: boolean;
}): ServerAlertReach {
  return ServerAlertReachUtil.getReach({
    settings: {
      smsNumber: data.smsNumber ?? null,
      isPushOn: data.isPushOn ?? true,
      adminNotificationEmail: null,
      isMasterAdminsFallbackOn: true,
    },
    answer: {
      channels: [
        channel(ServerSendingChannel.Email),
        channel(ServerSendingChannel.SMS),
        channel(ServerSendingChannel.Push),
      ],
      globalProbes: null,
    },
    masterAdmins: 1,
    masterAdminsWithDevices: data.devices ? 1 : 0,
    devices: data.devices ?? 0,
  });
}

// A server with everything else done.
function facts(
  overrides: Partial<ServerSetupFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: ServerSetupChecklistUtil.getAnswer({
      facts: {
        isHttpsSetUp: true,
        areSignupsClosed: true,
        email: channel(ServerSendingChannel.Email),
        sms: channel(ServerSendingChannel.SMS),
        call: channel(ServerSendingChannel.Call),
        emailSentThrough: "smtp.example.com",
        smsSentThrough: "Twilio",
        callSentThrough: "Twilio",
        globalProbes: { total: 1, reporting: 1 },
        updateChecks: {
          isDisabled: false,
          lastCheckedAt: EARLIER,
          lastFailure: null,
        },
        lastBackup: { succeeded: true, finishedAt: EARLIER, error: null },
        hasScheduledBackups: true,
        isBrowserPushSetUp: true,
        hasAiProvider: true,
        hasSingleSignOn: true,
        choices: { choices: {}, hiddenBy: {} },
        ...overrides,
      },
      readerUserId: null,
    }),
  };
}

function findings(
  overrides: Partial<ServerSetupFacts>,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.evaluate(facts(overrides));
}

describe("outage notifications that reach nobody", () => {
  test("a fresh install with no master admin device and no number: worth a look, with the fix", () => {
    const said: Array<InstallationHealthFinding> = findings({
      outageNotifications: reach({ devices: 0 }),
    });

    expect(said).toHaveLength(1);

    const finding: InstallationHealthFinding = said[0]!;

    expect(finding.id).toBe(
      InstallationHealthFindingId.OutageNotificationsReachNobody,
    );
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("Outage notifications reach nobody");
    expect(finding.words).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.OutageNotificationsReachNobody
      ].words,
    );
    expect(finding.fix).toContain("Sign in to the OneUptime app");
    expect(finding.fix).toContain("Send Test");
    expect(finding.adminPath).toBe(SERVER_SETUP_ADMIN_PATHS.email);
  });

  test("push turned off and no number reaches nobody either", () => {
    expect(
      findings({
        outageNotifications: reach({ devices: 3, isPushOn: false }),
      }).map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.OutageNotificationsReachNobody]);
  });

  test("a master admin signing in to the app, or a number to text, clears it", () => {
    expect(findings({ outageNotifications: reach({ devices: 1 }) })).toEqual(
      [],
    );
    expect(
      findings({ outageNotifications: reach({ smsNumber: "+15550100" }) }),
    ).toEqual([]);
  });

  test("nothing while who they reach could not be read", () => {
    for (const outageNotifications of [null, undefined]) {
      expect(
        findings({ outageNotifications: outageNotifications }).map(
          (finding: InstallationHealthFinding): string => {
            return finding.id;
          },
        ),
      ).not.toContain(
        InstallationHealthFindingId.OutageNotificationsReachNobody,
      );
    }
  });

  test("nothing once an admin marked the step as not needed", () => {
    expect(
      findings({
        outageNotifications: reach({ devices: 0 }),
        choices: {
          choices: {
            [ServerSetupCheckId.OutageNotifications]: {
              kind: ServerSetupChoiceKind.Skipped,
              at: EARLIER,
              byUserId: null,
            },
          },
          hiddenBy: {},
        },
      }),
    ).toEqual([]);
  });
});
