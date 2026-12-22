import ServerAlertReachUtil, {
  ServerAlertReach,
  ServerAlertReachFacts,
} from "../../../Types/ServerSending/ServerAlertReach";
import ServerAlertsAnswerUtil, {
  SERVER_ALERT_NOT_SENT_REASONS,
  ServerAlertTestResult,
} from "../../../Types/ServerSending/ServerAlertsAnswer";
import { ServerAlertChannel } from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * WHOM AN OUTAGE NOTIFICATION REACHES (#12787).
 *
 * On a stock self-hosted server push was on but reached no device, no
 * number was texted and the Admin Notification Email was empty: Outage
 * Notifications looked set up and told nobody when the server's email
 * stopped. Who each way reaches is worked out from what master admins
 * chose, where the server's channels stand and how many devices push
 * reaches; what matters when email stops is push and SMS alone. What the
 * Admin Dashboard reads back is read strictly: what it leaves out reaches
 * nobody and took nothing.
 */

function channel(
  name: ServerSendingChannel,
  state: ServerSendingState = ServerSendingState.Working,
): ServerChannelStatus {
  return { channel: name, state: state } as ServerChannelStatus;
}

function facts(
  overrides: Partial<ServerAlertReachFacts> = {},
  states: Partial<Record<ServerSendingChannel, ServerSendingState>> = {},
): ServerAlertReachFacts {
  return {
    settings: {
      smsNumber: null,
      isPushOn: true,
      adminNotificationEmail: null,
      isMasterAdminsFallbackOn: true,
    },
    answer: {
      channels: [
        ServerSendingChannel.Email,
        ServerSendingChannel.SMS,
        ServerSendingChannel.Push,
      ].map((name: ServerSendingChannel): ServerChannelStatus => {
        return channel(name, states[name]);
      }),
      globalProbes: null,
    },
    masterAdmins: 1,
    masterAdminsWithDevices: 0,
    devices: 0,
    ...overrides,
  };
}

describe("whom outage notifications reach", () => {
  test("a new server: push on, but no master admin has a device, and no number: nobody when email stops", () => {
    const reach: ServerAlertReach = ServerAlertReachUtil.getReach(facts());

    expect(reach.push).toEqual({
      isOn: true,
      canSend: true,
      reaches: false,
      devices: 0,
      masterAdminsWithDevices: 0,
      masterAdmins: 1,
    });
    expect(reach.sms.reaches).toBe(false);
    expect(reach.adminNotificationEmail.reaches).toBe(false);
    // Their own email, while the server's works: not when it stops.
    expect(reach.masterAdminsEmail).toEqual({
      isOn: true,
      canSend: true,
      reaches: true,
      masterAdmins: 1,
    });
    expect(reach.reachesWhenEmailFails).toBe(false);
  });

  test("a master admin who signed in to the app is reached by push", () => {
    const reach: ServerAlertReach = ServerAlertReachUtil.getReach(
      facts({ devices: 2, masterAdminsWithDevices: 1 }),
    );

    expect(reach.push.reaches).toBe(true);
    expect(reach.push.devices).toBe(2);
    expect(reach.reachesWhenEmailFails).toBe(true);
  });

  test("a number to text reaches someone while the server's SMS can send", () => {
    const withNumber: Partial<ServerAlertReachFacts> = {
      settings: {
        smsNumber: "+15550100",
        isPushOn: false,
        adminNotificationEmail: null,
      },
    };

    expect(
      ServerAlertReachUtil.getReach(facts(withNumber)).reachesWhenEmailFails,
    ).toBe(true);

    for (const state of [
      ServerSendingState.NotSetUp,
      ServerSendingState.Failing,
    ]) {
      const reach: ServerAlertReach = ServerAlertReachUtil.getReach(
        facts(withNumber, { [ServerSendingChannel.SMS]: state }),
      );

      expect(reach.sms).toEqual({ isOn: true, canSend: false, reaches: false });
      expect(reach.reachesWhenEmailFails).toBe(false);
    }
  });

  test("push turned off, or push the server cannot send, reaches no device it has", () => {
    expect(
      ServerAlertReachUtil.getReach(
        facts({
          devices: 2,
          masterAdminsWithDevices: 1,
          settings: {
            smsNumber: null,
            isPushOn: false,
            adminNotificationEmail: null,
          },
        }),
      ).push.reaches,
    ).toBe(false);
    expect(
      ServerAlertReachUtil.getReach(
        facts(
          { devices: 2, masterAdminsWithDevices: 1 },
          { [ServerSendingChannel.Push]: ServerSendingState.NotSetUp },
        ),
      ).reachesWhenEmailFails,
    ).toBe(false);
  });

  test("the Admin Notification Email and their own email reach someone only while email can send", () => {
    const withAddress: Partial<ServerAlertReachFacts> = {
      settings: {
        smsNumber: null,
        isPushOn: true,
        adminNotificationEmail: "ops@example.test",
        isMasterAdminsFallbackOn: true,
      },
    };

    expect(
      ServerAlertReachUtil.getReach(facts(withAddress)).adminNotificationEmail
        .reaches,
    ).toBe(true);

    const failing: ServerAlertReach = ServerAlertReachUtil.getReach(
      facts(withAddress, {
        [ServerSendingChannel.Email]: ServerSendingState.Failing,
      }),
    );

    expect(failing.adminNotificationEmail.reaches).toBe(false);
    expect(failing.masterAdminsEmail.reaches).toBe(false);
  });

  test("their own email reaches nobody with no master admin, or with it off", () => {
    expect(
      ServerAlertReachUtil.getReach(facts({ masterAdmins: 0 }))
        .masterAdminsEmail.reaches,
    ).toBe(false);
    expect(
      ServerAlertReachUtil.getReach(
        facts({
          settings: {
            smsNumber: null,
            isPushOn: true,
            adminNotificationEmail: null,
          },
        }),
      ).masterAdminsEmail,
    ).toMatchObject({ isOn: false, reaches: false });
  });

  test("counts that are not counts are none", () => {
    const reach: ServerAlertReach = ServerAlertReachUtil.getReach(
      facts({ devices: -3, masterAdmins: Number.NaN }),
    );

    expect(reach.push.devices).toBe(0);
    expect(reach.push.masterAdmins).toBe(0);
    expect(reach.push.reaches).toBe(false);
  });
});

describe("what the Admin Dashboard reads back", () => {
  test("a reach survives the trip as JSON", () => {
    const reach: ServerAlertReach = ServerAlertReachUtil.getReach(
      facts({ devices: 2, masterAdminsWithDevices: 1 }),
    );

    expect(
      ServerAlertReachUtil.parse(JSON.parse(JSON.stringify(reach))),
    ).toEqual(reach);
    expect(
      ServerAlertsAnswerUtil.parseAnswer(
        JSON.parse(JSON.stringify({ reach: reach })),
      ),
    ).toEqual({ reach: reach, told: null });
  });

  test("an answer that is not one reaches nobody, or could not be read", () => {
    for (const value of [null, undefined, "reach", 3, []]) {
      expect(ServerAlertReachUtil.parse(value)).toBeNull();
      expect(ServerAlertsAnswerUtil.parseAnswer({ reach: value })).toEqual({
        reach: null,
        told: null,
      });
    }

    expect(ServerAlertReachUtil.parse({ push: { reaches: "yes" } })).toEqual({
      push: {
        isOn: false,
        canSend: false,
        reaches: false,
        devices: 0,
        masterAdminsWithDevices: 0,
        masterAdmins: 0,
      },
      sms: { isOn: false, canSend: false, reaches: false },
      adminNotificationEmail: { isOn: false, canSend: false, reaches: false },
      masterAdminsEmail: {
        isOn: false,
        canSend: false,
        reaches: false,
        masterAdmins: 0,
      },
      reachesWhenEmailFails: false,
    });
  });

  test("a test's results: each way once named, whether it took it, and why not in at most 500 characters", () => {
    const results: Array<ServerAlertTestResult> =
      ServerAlertsAnswerUtil.parseTestAnswer({
        results: [
          { channel: ServerAlertChannel.Push, took: true, said: null },
          {
            channel: ServerAlertChannel.SMS,
            took: false,
            said: `  ${"x".repeat(600)}  `,
          },
          { channel: "fax", took: true, said: null },
          { channel: ServerAlertChannel.Email, took: "yes", said: "  " },
          null,
          "push",
        ],
      }).results;

    expect(results).toEqual([
      { channel: ServerAlertChannel.Push, took: true, said: null },
      { channel: ServerAlertChannel.SMS, took: false, said: "x".repeat(500) },
      { channel: ServerAlertChannel.Email, took: false, said: null },
    ]);
    expect(ServerAlertsAnswerUtil.parseTestAnswer(null)).toEqual({
      results: [],
    });
  });

  test("the server's own reasons are whole sentences", () => {
    for (const reason of Object.values(SERVER_ALERT_NOT_SENT_REASONS)) {
      expect(reason).toMatch(/^[A-Z].*\.$/);
    }
  });
});
