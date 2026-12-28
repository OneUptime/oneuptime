/*
 * Acknowledging every open record of a list at once (Inbox > Active >
 * Acknowledge All): the run, and what the responder is told about it.
 *
 * Acknowledging stops a record's on-call pages escalating
 * (Common/Server/Utils/OnCall/OnCallRecordStates reads an acknowledged
 * record as handled), so it is asked for in so many words before it runs,
 * and afterwards the responder hears once how it went, not once per row.
 */

// What became of one record: sent, queued offline, or left alone (busy).
export type AcknowledgeOutcome = "completed" | "queued" | "skipped";

export interface BulkAcknowledgeSummary {
  // The records the run tried: every one that was not skipped.
  attempted: number;
  completed: number;
  queued: number;
  failed: number;
}

export interface RecordNoun {
  one: string;
  many: string;
}

// Few enough at once that a phone on a poor network is not swamped.
const CONCURRENT_REQUESTS: number = 4;

/*
 * Acknowledges each record, a few at a time. A record that fails does not
 * stop the others: it is counted, and the run goes on.
 */
export async function acknowledgeEach<T>(
  records: ReadonlyArray<T>,
  acknowledge: (record: T) => Promise<AcknowledgeOutcome>,
  concurrency: number = CONCURRENT_REQUESTS,
): Promise<BulkAcknowledgeSummary> {
  const summary: BulkAcknowledgeSummary = {
    attempted: 0,
    completed: 0,
    queued: 0,
    failed: 0,
  };
  let next: number = 0;

  const worker: () => Promise<void> = async (): Promise<void> => {
    while (next < records.length) {
      const record: T = records[next]!;
      next += 1;
      try {
        const outcome: AcknowledgeOutcome = await acknowledge(record);
        if (outcome === "skipped") {
          continue;
        }
        summary.attempted += 1;
        summary[outcome] += 1;
      } catch {
        summary.attempted += 1;
        summary.failed += 1;
      }
    }
  };

  await Promise.all(
    Array.from(
      { length: Math.max(1, Math.min(concurrency, records.length)) },
      worker,
    ),
  );
  return summary;
}

function countOf(count: number, noun: RecordNoun): string {
  return `${count} ${count === 1 ? noun.one : noun.many}`;
}

// The question asked before the run.
export function confirmAcknowledgeAll(
  count: number,
  noun: RecordNoun,
): { title: string; message: string; confirmLabel: string } {
  return {
    title: `Acknowledge ${countOf(count, noun)}?`,
    message:
      "Your team sees you are on each of them, and their on-call pages stop escalating.",
    confirmLabel: "Acknowledge All",
  };
}

/*
 * How the run went, said once: a toast when every record was acknowledged
 * or queued, an alert when any was not, since those are still paging.
 * Null when there was nothing to do.
 */
export function describeAcknowledgeAll(
  summary: BulkAcknowledgeSummary,
  noun: RecordNoun,
):
  | { kind: "toast"; message: string; tone: "success" | "warning" }
  | { kind: "alert"; title: string; message: string }
  | null {
  if (summary.attempted === 0) {
    return null;
  }

  if (summary.failed > 0) {
    const allFailed: boolean = summary.failed === summary.attempted;
    return {
      kind: "alert",
      title: allFailed
        ? `Could not acknowledge the ${noun.many}`
        : `Some ${noun.many} were not acknowledged`,
      message: allFailed
        ? `${summary.failed === 1 ? `The ${noun.one} is` : `All ${countOf(summary.failed, noun)} are`} still unacknowledged. Check your connection and try again.`
        : `${summary.failed} of ${countOf(summary.attempted, noun)} could not be acknowledged and ${summary.failed === 1 ? "is" : "are"} still unacknowledged.`,
    };
  }

  if (summary.queued === 0) {
    return {
      kind: "toast",
      message: `${countOf(summary.completed, noun)} acknowledged`,
      tone: "success",
    };
  }

  return {
    kind: "toast",
    message:
      summary.completed === 0
        ? `${countOf(summary.queued, noun)} queued — will sync when online`
        : `${summary.completed} acknowledged, ${summary.queued} queued — will sync when online`,
    tone: "warning",
  };
}
