import { AppVersion, SelfHeartbeatUrl } from "../../EnvironmentConfig";
import GlobalCache from "../../Infrastructure/GlobalCache";
import { QueueName } from "../../Infrastructure/Queue";
import QueueLiveness, {
  QueueLivenessAnswer,
} from "../../Infrastructure/QueueLiveness";
import Redis from "../../Infrastructure/Redis";
import InfrastructureStatus from "../../Infrastructure/Status";
import logger from "../Logger";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import QueueWorkersHealthUtil, {
  QueueWorkersVerdict,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import SelfHeartbeatHealthUtil, {
  InstallationHealthSelfHeartbeat,
  SelfHeartbeatAttempt,
} from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../Utils/API";

/*
 * THE HEARTBEAT ONEUPTIME SENDS SOMEONE OUTSIDE IT (#12784).
 *
 * Every alert OneUptime sends about itself - to its master admins, by
 * email, SMS or push - comes from inside it. When the workers, PostgreSQL
 * or Valkey stop, those alerts stop with them, and nobody is told. So, with
 * SELF_HEARTBEAT_URL set, a worker job (SelfHeartbeat:Send) calls that URL
 * every minute: an Incoming Request monitor on OneUptime Cloud or another
 * OneUptime, or any service that alerts when the calls stop (a dead man's
 * switch). It calls only while this OneUptime is well:
 *
 *   - PostgreSQL, ClickHouse and Valkey answer;
 *   - a server takes the jobs of paging, notifications and the scheduled
 *     jobs (QueueLiveness, QueueWorkersHealth), and none of paging's
 *     scheduled jobs is more than five minutes late. A queue whose workers
 *     Valkey would not count holds nothing back: the job runs on one of
 *     them, so a server takes its jobs. Notifications or other scheduled
 *     jobs that are late hold nothing back either: a burst of subscriber
 *     notifications during an incident must not look like OneUptime
 *     stopping. OneUptime Health and master admins are told of that.
 *
 * When any of them stops, so do the calls - the job itself stops with the
 * workers or Valkey - and whoever watches the URL hears of it within
 * minutes. With the setting empty no call is ever made.
 *
 * The call is a POST of the version this server runs, and nothing else.
 * The last one is kept in Valkey with what the URL answered, for OneUptime
 * Health. The URL is never shown or logged, only its host: it holds the
 * monitor's secret key.
 */

// The queues whose stop silences OneUptime: paging, notifications and the scheduled jobs.
export const SELF_HEARTBEAT_QUEUES: ReadonlyArray<QueueName> = [
  QueueName.WorkerCritical,
  QueueName.WorkerNotifications,
  QueueName.Worker,
];

// How long the URL has to answer.
export const SELF_HEARTBEAT_TIMEOUT_MS: number = 15 * 1000;

// How long PostgreSQL, ClickHouse and Valkey each have to answer before the heartbeat is held back.
const DATASTORE_CHECK_TIMEOUT_MS: number = 5 * 1000;

const SELF_HEARTBEAT_NAMESPACE: string = "self-heartbeat";
const LAST_ATTEMPT_KEY: string = "last-attempt";

// Long past anything Health reads: only so a heartbeat turned off is not kept for good.
const LAST_ATTEMPT_TTL_IN_SECONDS: number = 7 * 24 * 60 * 60;

// Longest error kept of a heartbeat that got no answer.
const ERROR_MAX_LENGTH: number = 200;

// What a heartbeat that cannot be sent is held back by; null when nothing holds it back.
export type SelfHeartbeatHoldBack = string | null;

const messageOf: (error: unknown) => string = (error: unknown): string => {
  return (error as Error)?.message || String(error);
};

export default class SelfHeartbeat {
  /*
   * The host the heartbeat URL calls; null when the URL is empty, or not an
   * http or https URL, which the heartbeat never calls.
   */
  public static getHost(url: string = SelfHeartbeatUrl): string | null {
    const trimmed: string = (url || "").trim();

    if (!trimmed) {
      return null;
    }

    try {
      const parsed: globalThis.URL = new globalThis.URL(trimmed);

      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
        return null;
      }

      return parsed.hostname || null;
    } catch {
      return null;
    }
  }

  /*
   * What the queues hold the heartbeat back by: one no server takes jobs
   * from, or paging's scheduled jobs more than five minutes late.
   */
  public static getQueuesHoldBack(
    queues: ReadonlyArray<QueueLivenessAnswer>,
  ): SelfHeartbeatHoldBack {
    const verdict: QueueWorkersVerdict = QueueWorkersHealthUtil.judge(
      queues.map((queue: QueueLivenessAnswer) => {
        return {
          name: queue.queueName,
          waiting: 0,
          workers: queue.workers,
          overdue: queue.overdue,
        };
      }),
    );

    if (verdict.withoutWorkers.length > 0) {
      return `no server takes jobs from ${verdict.withoutWorkers.join(", ")}`;
    }

    const paging: QueueLivenessAnswer | undefined = queues.find(
      (queue: QueueLivenessAnswer): boolean => {
        return queue.queueName === QueueName.WorkerCritical;
      },
    );

    if (paging && paging.overdue !== null && paging.overdue > 0) {
      return `${paging.overdue} scheduled jobs of the ${paging.queueName} queue are more than five minutes late`;
    }

    return null;
  }

  /*
   * Whether this OneUptime is well enough to say so: what holds the
   * heartbeat back, or null when nothing does. Never throws.
   */
  public static async getHoldBack(): Promise<SelfHeartbeatHoldBack> {
    try {
      await InfrastructureStatus.checkStatus({
        checkRedisStatus: true,
        checkPostgresStatus: true,
        checkClickhouseStatus: true,
        checkTimeoutMs: DATASTORE_CHECK_TIMEOUT_MS,
      });
    } catch (err) {
      return messageOf(err);
    }

    try {
      return SelfHeartbeat.getQueuesHoldBack(
        await QueueLiveness.read({ queueNames: [...SELF_HEARTBEAT_QUEUES] }),
      );
    } catch (err) {
      return `the queues could not be read: ${messageOf(err)}`;
    }
  }

  /*
   * Calls the URL once, and says what it answered. Never throws, and never
   * names the URL in what it says: only its host.
   */
  public static async call(data: {
    url: string;
    now: Date;
  }): Promise<SelfHeartbeatAttempt> {
    const at: string = data.now.toISOString();
    const withoutUrl: (message: string) => string = (
      message: string,
    ): string => {
      return message
        .split(data.url)
        .join(SelfHeartbeat.getHost(data.url) || "the heartbeat URL")
        .slice(0, ERROR_MAX_LENGTH);
    };

    if (!SelfHeartbeat.getHost(data.url)) {
      return {
        at,
        statusCode: null,
        error: "SELF_HEARTBEAT_URL is not an http or https URL.",
      };
    }

    let response: HTTPResponse<JSONObject> | HTTPErrorResponse;

    try {
      response = await API.post<JSONObject>({
        url: URL.fromString(data.url),
        data: { version: AppVersion },
        options: { timeout: SELF_HEARTBEAT_TIMEOUT_MS },
      });
    } catch (err) {
      return { at, statusCode: null, error: withoutUrl(messageOf(err)) };
    }

    return { at, statusCode: response.statusCode, error: null };
  }

  // Keeps the heartbeat just sent, for OneUptime Health. Never throws.
  public static async record(attempt: SelfHeartbeatAttempt): Promise<void> {
    try {
      await GlobalCache.setString(
        SELF_HEARTBEAT_NAMESPACE,
        LAST_ATTEMPT_KEY,
        JSON.stringify(attempt),
        { expiresInSeconds: LAST_ATTEMPT_TTL_IN_SECONDS },
      );
    } catch (err) {
      logger.warn(
        `Could not keep the heartbeat just sent for OneUptime Health: ${messageOf(err)}`,
      );
    }
  }

  /*
   * One heartbeat: sent while nothing holds it back, and kept. Null when
   * none was sent: no URL is set - then no call is made - or something
   * holds it back, which is logged.
   */
  public static async send(
    data: { url?: string | undefined; now?: Date | undefined } = {},
  ): Promise<SelfHeartbeatAttempt | null> {
    const url: string = (data.url ?? SelfHeartbeatUrl).trim();

    if (!url) {
      return null;
    }

    const holdBack: SelfHeartbeatHoldBack = await SelfHeartbeat.getHoldBack();

    if (holdBack) {
      logger.warn(
        `No heartbeat sent to ${SelfHeartbeat.getHost(url) || "SELF_HEARTBEAT_URL"}: ${holdBack}. Whoever watches it hears of it.`,
      );
      return null;
    }

    const attempt: SelfHeartbeatAttempt = await SelfHeartbeat.call({
      url,
      now: data.now || new Date(),
    });

    if (!SelfHeartbeatHealthUtil.isTaken(attempt)) {
      logger.warn(
        `The heartbeat URL (${SelfHeartbeat.getHost(url) || "SELF_HEARTBEAT_URL"}) did not take the heartbeat: ${
          attempt.statusCode !== null
            ? `it answered ${attempt.statusCode}`
            : attempt.error
        }.`,
      );
    }

    await SelfHeartbeat.record(attempt);

    return attempt;
  }

  /*
   * The heartbeat, for OneUptime Health: null on a server that sends none -
   * no URL is set - and while what was last sent cannot be read, as when
   * Valkey does not answer, so nothing is said of it then.
   */
  public static async getSelfHeartbeat(
    url: string = SelfHeartbeatUrl,
  ): Promise<InstallationHealthSelfHeartbeat | null> {
    const trimmed: string = (url || "").trim();

    if (!trimmed) {
      return null;
    }

    const host: string = SelfHeartbeat.getHost(trimmed) || "SELF_HEARTBEAT_URL";

    if (!Redis.isConnected()) {
      return null;
    }

    try {
      const value: string | null = await GlobalCache.getString(
        SELF_HEARTBEAT_NAMESPACE,
        LAST_ATTEMPT_KEY,
      );

      return {
        host,
        lastAttempt: value
          ? SelfHeartbeatHealthUtil.readAttempt(JSON.parse(value))
          : null,
      };
    } catch (err) {
      logger.warn(`Could not read the heartbeat last sent: ${messageOf(err)}`);
      return null;
    }
  }
}
