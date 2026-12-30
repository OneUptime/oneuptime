/*
 * WHOM AN OUTAGE NOTIFICATION REACHES (#12787), as the server answers it
 * (rust/crates/ou-workers/src/executors/server_alert_card.rs, reach).
 *
 * Outage Notifications are for when nobody looks, above all when the
 * server's own email stops working. On a new self-hosted server push is on,
 * but no master admin has a device it reaches, no number is texted and the
 * Admin Notification Email is empty: it looks set up and reaches nobody. So
 * the Outage Notifications card says whom each way reaches, and the server
 * setup checklist and OneUptime Health say when nobody is told.
 */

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
