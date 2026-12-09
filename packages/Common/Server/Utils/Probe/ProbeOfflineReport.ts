import GlobalCache from "../../Infrastructure/GlobalCache";
import logger from "../Logger";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProbeStatusReport from "../../../Types/Probe/ProbeStatusReport";

/*
 * WHAT A PROBE'S OFFLINE REPORT SAYS, AND WHETHER ANYBODY IS EMAILED ABOUT
 * IT (#12968).
 *
 * At each start, every replica of a probe tests whether it can reach
 * well-known websites, ports and ping on the internet, and reports what
 * failed (Probe Services/Register.reportIfOffline). A self-hosted OneUptime
 * emails what it is told to whoever looks after the probe: the admin
 * notification email for a global probe, the project's owners for a custom
 * one.
 *
 *   - A probe that only cannot ping is not offline: it checks ping monitors
 *     over TCP port 80 instead, and its ICMP self-check shows on its page
 *     and in OneUptime Health. Nobody is emailed. Before, each start of
 *     each replica of a probe without CAP_NET_RAW emailed "Probe Offline",
 *     saying it might be powered off.
 *   - A probe that cannot reach websites or ports is emailed about with a
 *     subject that says what is wrong, at most once a day for each probe,
 *     however many of its replicas start.
 *
 * Pure but for claimTodaysEmail: the route reads the probe and the people
 * to tell, and sends.
 */

export interface ProbeOfflineChecks {
  isWebsiteCheckOffline: boolean;
  isPingCheckOffline: boolean;
  isPortCheckOffline: boolean;
}

// Where the day's email of each probe is written down, by probe id.
export const PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE: string =
  "probe-offline-email";

// A probe's owners are emailed about it at most once in this long.
export const PROBE_OFFLINE_EMAIL_EVERY_SECONDS: number = 24 * 60 * 60;

// Why the admin notification email was told about a global probe.
export const GLOBAL_PROBE_OFFLINE_EMAIL_REASON: string =
  "This email is sent to you because you have listed this email as a notification email in the Admin Dashboard. To change this email, please visit the Admin Dashboard > Settings > Email.";

// Why a project's owners were told about its custom probe.
export const PROJECT_PROBE_OFFLINE_EMAIL_REASON: string =
  "This email is sent to you because you are listed as an owner of the project that this probe is associated with. To change this email, please visit the Project Dashboard > Settings > Teams and Members > Owners.";

export default class ProbeOfflineReport {
  // What the probe's report says failed. Anything but a check named is "it worked".
  public static readChecks(
    statusReport: Partial<ProbeStatusReport> | JSONObject | null | undefined,
  ): ProbeOfflineChecks {
    return {
      isWebsiteCheckOffline: Boolean(statusReport?.["isWebsiteCheckOffline"]),
      isPingCheckOffline: Boolean(statusReport?.["isPingCheckOffline"]),
      isPortCheckOffline: Boolean(statusReport?.["isPortCheckOffline"]),
    };
  }

  /*
   * Whether the report is worth an email: the probe cannot reach websites
   * or ports. One that only cannot ping checks ping monitors over TCP port
   * 80, and its page and OneUptime Health say so.
   */
  public static needsEmail(checks: ProbeOfflineChecks): boolean {
    return checks.isWebsiteCheckOffline || checks.isPortCheckOffline;
  }

  // What is wrong, in a few words, after the probe's name.
  public static getProblem(checks: ProbeOfflineChecks): string {
    if (checks.isWebsiteCheckOffline && checks.isPortCheckOffline) {
      return "cannot reach the internet";
    }

    if (checks.isWebsiteCheckOffline) {
      return "cannot reach websites";
    }

    if (checks.isPortCheckOffline) {
      return "cannot connect on port 80";
    }

    return "cannot ping";
  }

  // The email's subject, naming the probe and what is wrong.
  public static getSubject(data: {
    probeName?: string | null | undefined;
    checks: ProbeOfflineChecks;
  }): string {
    const probeName: string = (data.probeName || "").trim();

    return `ACTION REQUIRED: ${probeName ? `Probe ${probeName}` : "A probe"} ${ProbeOfflineReport.getProblem(data.checks)}`;
  }

  // What failed, and what it means for the monitors the probe checks.
  public static describeIssue(checks: ProbeOfflineChecks): string {
    const sentences: Array<string> = [];

    if (checks.isWebsiteCheckOffline) {
      sentences.push(
        "This probe could not reach well-known websites over HTTPS, so its website and API monitors may report sites offline that are up.",
      );
    }

    if (checks.isPortCheckOffline) {
      sentences.push(
        "This probe could not connect to well-known servers on port 80, so its port monitors may report servers offline that are up.",
      );
    }

    if (checks.isPingCheckOffline) {
      sentences.push(
        ProbeOfflineReport.needsEmail(checks)
          ? "It cannot ping either, so its ping monitors may report hosts offline that are up."
          : "This probe cannot ping, so it checks ping monitors over TCP port 80 instead.",
      );
    }

    return sentences.join(" ");
  }

  // The ProbeOffline template's variables.
  public static getEmailVars(data: {
    probeName?: string | null | undefined;
    probeDescription?: string | null | undefined;
    projectId?: ObjectID | null | undefined;
    probeId?: ObjectID | null | undefined;
    hostname?: string | null | undefined;
    emailReason: string;
    checks: ProbeOfflineChecks;
  }): Dictionary<string> {
    return {
      probeName: data.probeName || "",
      probeDescription: data.probeDescription || "",
      projectId: data.projectId?.toString() || "",
      probeId: data.probeId?.toString() || "",
      hostname: data.hostname || "",
      emailReason: data.emailReason,
      problem: ProbeOfflineReport.getProblem(data.checks),
      issue: ProbeOfflineReport.describeIssue(data.checks),
    };
  }

  /*
   * Whether this is the probe's first email today: true for the one
   * report, of however many of its replicas start, that writes down the
   * day's email first. When the cache cannot be reached the email is sent:
   * a probe that cannot reach what it checks is worth a second email, not
   * none.
   */
  public static async claimTodaysEmail(probeId: ObjectID): Promise<boolean> {
    try {
      return await GlobalCache.setStringIfNotExists(
        PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE,
        probeId.toString(),
        OneUptimeDate.getCurrentDate().toISOString(),
        { expiresInSeconds: PROBE_OFFLINE_EMAIL_EVERY_SECONDS },
      );
    } catch (err) {
      logger.error(
        `Could not read whether the owners of probe ${probeId.toString()} were emailed about it today, so they are emailed now.`,
      );
      logger.error(err);
      return true;
    }
  }
}
