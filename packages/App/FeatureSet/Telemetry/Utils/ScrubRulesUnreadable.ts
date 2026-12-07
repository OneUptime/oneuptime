import ObjectID from "Common/Types/ObjectID";

/*
 * A BATCH IS NOT STORED WITHOUT THE SCRUB RULES ITS PROJECT HAS (#12550).
 *
 * A project's scrub rules that cannot be read again keep what this server
 * read last (PipelineCache, #12532). One whose rules this server never
 * read has nothing to fall back on: its first read failing - a Postgres
 * timeout, a pool used up under load, a failover - used to leave the batch
 * without them, and the secrets the project asked to hide reached
 * ClickHouse. That happened in a pod's first minutes, when a deploy or a
 * scale-up met Postgres trouble, and to a project's first batch on a pod
 * during an outage.
 *
 * Now, when the project is KNOWN to have scrub rules - which projects have
 * them was read (ConfiguredProjects, #12281) and lists it - the batch is
 * not stored. Its load throws this, and:
 *
 *   - a queued batch (OTLP logs and traces, Fluentd, syslog over HTTP)
 *     fails this attempt, and BullMQ tries it again - on any worker, most
 *     likely one that has the rules - 5 s and then 10 s later. Three tries
 *     in all, over about 15 s. When the last one fails too, the batch is
 *     not stored: its body is deleted, the loss is counted and recorded as
 *     time OneUptime was not receiving, so checks that rest on silence do
 *     not hold it against the project (ProcessTelemetry). Each failed job
 *     leaves the queue then, so an outage of any length holds at most
 *     those 15 s of such batches: the queue does not grow with it.
 *   - a probe's syslog batch is answered 503, as one ClickHouse refused is:
 *     nothing of it was counted or written, and the probe sends it again,
 *     twice, within 30 s, then drops it (Probe/Services/SyslogReceiver.ts).
 *   - a session replay chunk was never stored without them: its load
 *     always threw (SessionReplayScrubService).
 *
 * A project whose set was never read - Postgres down since the pod started
 * - goes without its rules, as before: refusing every project's batches
 * because nothing can be read would lose the data of the many that have no
 * rules. So do drop filters, pipelines, metric pipeline rules and model
 * prices: going without them costs money or shape, not secrets.
 */
export class ScrubRulesUnreadableError extends Error {
  public readonly projectId: string;
  // "log scrub rules" or "trace scrub rules".
  public readonly what: string;
  // Why the read failed.
  public readonly causeError: unknown;

  public constructor(data: {
    what: string;
    projectId: ObjectID | string;
    cause: unknown;
  }) {
    super(
      `Could not read the ${data.what} of project ${data.projectId.toString()}, which has some, and this server has never read them: the batch is not stored without them${
        data.cause instanceof Error && data.cause.message
          ? ` (${data.cause.message})`
          : ""
      }.`,
    );
    this.name = "ScrubRulesUnreadableError";
    this.projectId = data.projectId.toString();
    this.what = data.what;
    this.causeError = data.cause;
  }
}

// Whether `err` is a ScrubRulesUnreadableError (by name, across module copies).
export function isScrubRulesUnreadable(
  err: unknown,
): err is ScrubRulesUnreadableError {
  return (
    err instanceof ScrubRulesUnreadableError ||
    (err as { name?: unknown } | null)?.name === "ScrubRulesUnreadableError"
  );
}
