import { isScrubRulesUnreadable } from "./ScrubRulesUnreadable";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";

/*
 * One of a batch's project configurations - its pipelines, drop filters,
 * scrub rules, model prices - or none when it cannot be read: a
 * configuration lookup error never fails ingest, but for the scrub rules
 * a project is known to have (below).
 *
 * A batch loads each of its configurations on its own, all at once
 * (#12281). They used to be loaded together, so that one that could not
 * be read - the LLM model prices, say - left the batch without its scrub
 * rules and drop filters too; or one after another, three waits in a row.
 *
 * A project whose configuration was read before keeps what was read last
 * when a read fails (PipelineCache, #12532): only one never read on this
 * server comes here without it. Logged once a minute at most for each
 * surface and kind, with how many batches went without it meanwhile: in
 * an outage, every batch of such a project fails its read.
 *
 * Except scrub rules the project is known to have (#12550): the batch is
 * not stored without them. Their load's ScrubRulesUnreadableError is let
 * through, to fail the batch - a queued one is tried again, a probe's is
 * answered 503 - and logged here as often, with how many batches were held
 * back meanwhile.
 */
export const FAILED_LOAD_LOG_INTERVAL_MS: number = 60 * 1000;

interface FailedLoadLog {
  loggedAt: number;
  // Batches that went without it, or were held back, since loggedAt, not logged.
  notLogged: number;
}

// By surface, kind and outcome: a few dozen at most.
const failedLoadLogs: Map<string, FailedLoadLog> = new Map<
  string,
  FailedLoadLog
>();

export async function loadProjectConfigOrNone<T>(data: {
  // Where the batch came in, for the log: "OTLP logs".
  surface: string;
  // What is loaded, for the log: "log scrub rules".
  what: string;
  projectId: ObjectID;
  load: () => Promise<T>;
  none: T;
}): Promise<T> {
  try {
    return await data.load();
  } catch (err) {
    // Never stored without the scrub rules its project has (#12550).
    if (isScrubRulesUnreadable(err)) {
      logFailedLoad(data, err, { isHeldBack: true });
      throw err;
    }

    logFailedLoad(data, err, { isHeldBack: false });

    return data.none;
  }
}

// Forget what was logged when: for tests.
export function forgetLoggedProjectConfigFailures(): void {
  failedLoadLogs.clear();
}

function logFailedLoad(
  data: { surface: string; what: string; projectId: ObjectID },
  err: unknown,
  outcome: {
    // The batch is not stored without it, and is tried again (#12550).
    isHeldBack: boolean;
  },
): void {
  const key: string = `${data.surface}\n${data.what}\n${outcome.isHeldBack ? "held back" : "without"}`;
  const now: number = Date.now();
  const last: FailedLoadLog | undefined = failedLoadLogs.get(key);

  if (
    last &&
    now >= last.loggedAt &&
    now - last.loggedAt < FAILED_LOAD_LOG_INTERVAL_MS
  ) {
    last.notLogged++;
    return;
  }

  const notLogged: number = last?.notLogged ?? 0;

  failedLoadLogs.set(key, { loggedAt: now, notLogged: 0 });

  // A log that fails must not fail the batch.
  try {
    if (outcome.isHeldBack) {
      logger.warn(
        `${data.surface}: could not read the ${data.what} of project ${data.projectId.toString()}, which has some, and this server has never read them; this batch is not stored without them, and is tried again${
          notLogged > 0
            ? ` (${notLogged} more batches were held back for their ${data.what} since the last report)`
            : ""
        }`,
      );
      logger.warn(err);
      return;
    }

    logger.error(
      `${data.surface}: could not load the ${data.what} of project ${data.projectId.toString()}; this batch is ingested without them${
        notLogged > 0
          ? ` (${notLogged} more batches went without their ${data.what} since the last report)`
          : ""
      }`,
    );
    logger.error(err);
  } catch {
    // Nothing more to do: the batch goes on, or is tried again.
  }
}
