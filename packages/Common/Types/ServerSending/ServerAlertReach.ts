import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingStatusAnswer,
} from "./ServerSendingStatus";

/*
 * WHOM AN OUTAGE NOTIFICATION REACHES (#12787).
 *
 * Outage Notifications (ServerAlerts) are for when nobody looks, above all
 * when the server's own email stops working. On a stock self-hosted server
 * push is on, but it reaches only the devices master admins signed in to
 * the OneUptime app on, and a new server has none; no number is texted; the
 * Admin Notification Email is empty. The feature looked set up and reached
 * nobody, and nothing said so.
 *
 * So this works out who each way reaches now, from what master admins
 * chose, where the server's channels stand and how many devices push
 * reaches. The Outage Notifications card says it ("Push reaches 2 devices
 * of master admins."), and the server setup checklist's Outage
 * notifications step and OneUptime Health say when nobody is reached.
 *
 * While the server's email works, the master admins' own email carries
 * what nothing they chose can (ServerAlertChannel.MasterAdmins). What
 * matters is who is told when the server's email stops working: push and
 * SMS only.
 *
 * Pure.
 */

/*
 * Where master admins chose the notifications go, as ServerAlerts'
 * getServerAlertSettings answers it.
 */
export interface ServerAlertReachSettings {
  smsNumber: string | null;
  isPushOn: boolean;
  adminNotificationEmail: string | null;
  isMasterAdminsFallbackOn?: boolean | undefined;
  /*
   * The alert destinations (#12789): those elsewhere are told when the
   * server's email stops; a project on this server is not.
   */
  destinations?: { elsewhere: number; onThisServer: number } | undefined;
}

// What the reach is worked out from.
export interface ServerAlertReachFacts {
  settings: ServerAlertReachSettings;
  // Where the server's own channels stand (ServerSendingStatus).
  answer: ServerSendingStatusAnswer;
  // The master admins who can be told: neither disabled nor blocked.
  masterAdmins: number;
  // Of them, those with a device push reaches.
  masterAdminsWithDevices: number;
  // Their devices push reaches, each once.
  devices: number;
}

// One way a notification goes.
export interface ServerAlertReachWay {
  // Chosen: push on, a number given, an address given, the fallback on.
  isOn: boolean;
  // The server can send through it now: set up, and not failing.
  canSend: boolean;
  // A notification would reach someone through it now.
  reaches: boolean;
}

export interface ServerAlertPushReach extends ServerAlertReachWay {
  devices: number;
  masterAdminsWithDevices: number;
  masterAdmins: number;
}

export interface ServerAlertMasterAdminsReach extends ServerAlertReachWay {
  masterAdmins: number;
}

// The body of GET /global-config/server-alerts' `reach`.
export interface ServerAlertReach {
  push: ServerAlertPushReach;
  sms: ServerAlertReachWay;
  adminNotificationEmail: ServerAlertReachWay;
  // Each master admin's own email, when nothing they chose can carry it.
  masterAdminsEmail: ServerAlertMasterAdminsReach;
  /*
   * A master admin is told when the server's email stops working: push
   * reaches a device, an SMS goes to the number given, or an alert
   * destination elsewhere takes it (#12789).
   */
  reachesWhenEmailFails: boolean;
}

const toCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

const readWay: (value: unknown) => ServerAlertReachWay = (
  value: unknown,
): ServerAlertReachWay => {
  const json: Record<string, unknown> =
    value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};

  return {
    isOn: json["isOn"] === true,
    canSend: json["canSend"] === true,
    reaches: json["reaches"] === true,
  };
};

export default class ServerAlertReachUtil {
  public static getReach(facts: ServerAlertReachFacts): ServerAlertReach {
    const canSend: (channel: ServerSendingChannel) => boolean = (
      channel: ServerSendingChannel,
    ): boolean => {
      const status: ServerChannelStatus | null =
        ServerSendingStatusUtil.getChannel(facts.answer, channel);

      return Boolean(status && ServerSendingStatusUtil.canSendNow(status));
    };

    const devices: number = toCount(facts.devices);
    const masterAdmins: number = toCount(facts.masterAdmins);
    const isPushOn: boolean = facts.settings.isPushOn;
    const canPush: boolean = canSend(ServerSendingChannel.Push);
    const hasNumber: boolean = Boolean(facts.settings.smsNumber);
    const canSms: boolean = canSend(ServerSendingChannel.SMS);
    const canEmail: boolean = canSend(ServerSendingChannel.Email);
    const hasAdminNotificationEmail: boolean = Boolean(
      facts.settings.adminNotificationEmail,
    );
    const isFallbackOn: boolean =
      facts.settings.isMasterAdminsFallbackOn === true;

    const push: ServerAlertPushReach = {
      isOn: isPushOn,
      canSend: canPush,
      reaches: isPushOn && canPush && devices > 0,
      devices: devices,
      masterAdminsWithDevices: toCount(facts.masterAdminsWithDevices),
      masterAdmins: masterAdmins,
    };
    const sms: ServerAlertReachWay = {
      isOn: hasNumber,
      canSend: canSms,
      reaches: hasNumber && canSms,
    };

    return {
      push: push,
      sms: sms,
      adminNotificationEmail: {
        isOn: hasAdminNotificationEmail,
        canSend: canEmail,
        reaches: hasAdminNotificationEmail && canEmail,
      },
      masterAdminsEmail: {
        isOn: isFallbackOn,
        canSend: canEmail,
        reaches: isFallbackOn && canEmail && masterAdmins > 0,
        masterAdmins: masterAdmins,
      },
      reachesWhenEmailFails:
        push.reaches ||
        sms.reaches ||
        toCount(facts.settings.destinations?.elsewhere) > 0,
    };
  }

  // Read strictly, as the Admin Dashboard gets it: anything unread reaches nobody.
  public static parse(value: unknown): ServerAlertReach | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const json: Record<string, unknown> = value as Record<string, unknown>;
    const push: Record<string, unknown> =
      json["push"] && typeof json["push"] === "object"
        ? (json["push"] as Record<string, unknown>)
        : {};
    const masterAdminsEmail: Record<string, unknown> =
      json["masterAdminsEmail"] && typeof json["masterAdminsEmail"] === "object"
        ? (json["masterAdminsEmail"] as Record<string, unknown>)
        : {};

    return {
      push: {
        ...readWay(push),
        devices: toCount(push["devices"]),
        masterAdminsWithDevices: toCount(push["masterAdminsWithDevices"]),
        masterAdmins: toCount(push["masterAdmins"]),
      },
      sms: readWay(json["sms"]),
      adminNotificationEmail: readWay(json["adminNotificationEmail"]),
      masterAdminsEmail: {
        ...readWay(masterAdminsEmail),
        masterAdmins: toCount(masterAdminsEmail["masterAdmins"]),
      },
      reachesWhenEmailFails: json["reachesWhenEmailFails"] === true,
    };
  }
}
