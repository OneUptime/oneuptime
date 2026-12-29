import { translationKey } from "../Translator";
import { ServerInstallKind } from "../ServerSetup/ServerInstallKind";
import { InstallKindWords } from "./InstallKindWords";

/*
 * THE HEARTBEAT THIS SERVER SENDS SOMEONE OUTSIDE IT, AS ONEUPTIME HEALTH
 * SAYS IT (#12784).
 *
 * Every alert OneUptime sends about itself comes from inside it, so when
 * the workers, PostgreSQL or Valkey stop, nobody is told. With
 * SELF_HEARTBEAT_URL set (selfMonitoring.heartbeatUrl in the Helm chart), a
 * worker calls that URL every minute while this server is well
 * (Server/Utils/InstanceHealth/SelfHeartbeat): an Incoming Request monitor
 * on OneUptime Cloud or another OneUptime, or any service that alerts when
 * the calls stop. The last call is kept, with what the URL answered, and
 * this is what OneUptime Health makes of it:
 *
 *   - a line on the "What needs attention" card: when the last heartbeat
 *     was sent, to which host, and the HTTP status it answered with;
 *   - a finding worth a look when the URL did not take the last one - an
 *     answer that is not 2xx, or no answer - since then whoever watches
 *     from outside hears nothing while all is well, and is not warned when
 *     it is not. A 401 or a 403 has words and a fix of its own: whoever
 *     watches most likely requires a secret (SELF_HEARTBEAT_SECRET, #16330).
 *
 * Only the URL's host is ever shown: the URL holds the monitor's secret key.
 *
 * Pure, with no Node or browser APIs.
 */

// One heartbeat sent.
export interface SelfHeartbeatAttempt {
  // When it was sent.
  at: string;
  // The HTTP status the URL answered with; null when no answer came.
  statusCode: number | null;
  // Why no answer came, or why the URL could not be called; null when one came.
  error: string | null;
}

// The heartbeat, on a server that sends one.
export interface InstallationHealthSelfHeartbeat {
  // The host of SELF_HEARTBEAT_URL: never the URL, which holds the monitor's key.
  host: string;
  // The last heartbeat sent; null while none has been.
  lastAttempt: SelfHeartbeatAttempt | null;
}

// The card's line about the heartbeat.
export const INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE: Readonly<{
  answered: string;
  notAnswered: string;
  none: string;
}> = {
  answered: translationKey(
    "Heartbeat sent {{time}} to {{host}}, which answered {{status}}.",
  ),
  notAnswered: translationKey(
    "Heartbeat sent {{time}} to {{host}}, which did not answer.",
  ),
  none: translationKey("No heartbeat sent to {{host}} yet."),
};

// The finding's words when the URL answered, with a status that is not 2xx.
export const INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS: string =
  translationKey(
    "The heartbeat URL answered {{status}} at {{time}}, so whoever watches this server from outside does not hear from it.",
  );

/*
 * The finding's words, and its fix, when the URL refused the heartbeat with
 * 401 or 403 (#16330): it requires a secret, as a OneUptime project that
 * requires one on every request does, and got none, or a wrong one.
 */
export const INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS: string =
  translationKey(
    "The heartbeat URL refused the heartbeat with {{status}} at {{time}}: most likely it requires a secret, and got none or a wrong one. Whoever watches this server from outside does not hear from it.",
  );

export const INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX: string =
  translationKey(
    "Set SELF_HEARTBEAT_SECRET in config.env, or selfMonitoring.heartbeatSecret in the Helm chart's values, to a secret the heartbeat URL accepts. For a OneUptime monitor, that is one of its project's, under Monitors > Settings > Inbound Webhook Secrets.",
  );

// The same, for this install only (InstallKindWords, #12793).
export const INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON: InstallKindWords =
  {
    [ServerInstallKind.DockerCompose]: translationKey(
      "Set SELF_HEARTBEAT_SECRET in config.env to a secret the heartbeat URL accepts, and run npm start. For a OneUptime monitor, that is one of its project's, under Monitors > Settings > Inbound Webhook Secrets.",
    ),
    [ServerInstallKind.Kubernetes]: translationKey(
      "Set selfMonitoring.heartbeatSecret in the Helm values to a secret the heartbeat URL accepts, and run helm upgrade. For a OneUptime monitor, that is one of its project's, under Monitors > Settings > Inbound Webhook Secrets.",
    ),
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Set SELF_HEARTBEAT_SECRET in .env beside compose.quickstart.yml to a secret the heartbeat URL accepts, and run docker compose -f compose.quickstart.yml up -d. For a OneUptime monitor, that is one of its project's, under Monitors > Settings > Inbound Webhook Secrets.",
    ),
  };

// Longest error kept of a heartbeat that got no answer.
const ERROR_MAX_LENGTH: number = 200;

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const isStatusCode: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 100 &&
    value <= 599
  );
};

export default class SelfHeartbeatHealthUtil {
  // Whether the URL took the heartbeat: it answered, with a 2xx status.
  public static isTaken(attempt: SelfHeartbeatAttempt): boolean {
    return (
      attempt.statusCode !== null &&
      attempt.statusCode >= 200 &&
      attempt.statusCode < 300
    );
  }

  // Whether that answer says that it wants a secret, or another one.
  public static isSecretRefused(statusCode: number | null): boolean {
    return statusCode === 401 || statusCode === 403;
  }

  // A heartbeat as kept, read strictly: anything else is none.
  public static readAttempt(value: unknown): SelfHeartbeatAttempt | null {
    if (!isObject(value)) {
      return null;
    }

    const at: unknown = value["at"];

    if (typeof at !== "string" || Number.isNaN(Date.parse(at))) {
      return null;
    }

    const statusCode: number | null = isStatusCode(value["statusCode"])
      ? value["statusCode"]
      : null;
    const error: string | null =
      typeof value["error"] === "string" && value["error"].trim()
        ? value["error"].trim().slice(0, ERROR_MAX_LENGTH)
        : null;

    // A heartbeat that got no answer says why.
    if (statusCode === null && !error) {
      return null;
    }

    return { at, statusCode, error: statusCode === null ? error : null };
  }

  // The heartbeat of a server's answer, read strictly; null: none sent here.
  public static read(value: unknown): InstallationHealthSelfHeartbeat | null {
    if (!isObject(value)) {
      return null;
    }

    const host: unknown = value["host"];

    if (typeof host !== "string" || !host.trim()) {
      return null;
    }

    return {
      host: host.trim(),
      lastAttempt: SelfHeartbeatHealthUtil.readAttempt(value["lastAttempt"]),
    };
  }

  /*
   * The card's line: its words and the values they name. The time is the
   * reader's to write, in their zone and on their clock.
   */
  public static getLine(heartbeat: InstallationHealthSelfHeartbeat): {
    words: string;
    values: Record<string, string>;
    time: string | null;
  } {
    const attempt: SelfHeartbeatAttempt | null = heartbeat.lastAttempt;

    if (!attempt) {
      return {
        words: INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.none,
        values: { host: heartbeat.host },
        time: null,
      };
    }

    if (attempt.statusCode === null) {
      return {
        words: INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.notAnswered,
        values: { host: heartbeat.host },
        time: attempt.at,
      };
    }

    return {
      words: INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE.answered,
      values: { host: heartbeat.host, status: String(attempt.statusCode) },
      time: attempt.at,
    };
  }
}
