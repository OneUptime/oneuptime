import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";

/*
 * One of a batch's project configurations - its pipelines, drop filters,
 * scrub rules, model prices - or none when it cannot be read: a
 * configuration lookup error never fails ingest.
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
 */
export const FAILED_LOAD_LOG_INTERVAL_MS: number = 60 * 1000;

interface FailedLoadLog {
  loggedAt: number;
  // Batches that went without it since loggedAt, not logged.
  notLogged: number;
}

// By surface and kind: a few dozen at most.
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
    logFailedLoad(data, err);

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
): void {
  const key: string = `${data.surface}\n${data.what}`;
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
    logger.error(
      `${data.surface}: could not load the ${data.what} of project ${data.projectId.toString()}; this batch is ingested without them${
        notLogged > 0
          ? ` (${notLogged} more batches went without their ${data.what} since the last report)`
          : ""
      }`,
    );
    logger.error(err);
  } catch {
    // Nothing more to do: the batch goes on without them.
  }
}
