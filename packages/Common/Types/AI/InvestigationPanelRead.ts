import ObjectID from "../ObjectID";

/*
 * What the AI investigation card tells /ai-investigation/{incident|alert}
 * it already holds (#12430), so a look at a run it has read brings only
 * what changed: the run's events after the newest it has, and nothing of a
 * report it already shows. The card looks again every few seconds while a
 * run is going, and every 30 seconds after; each look used to bring the
 * run's latest 500 events again, and a finished run's report, its evidence
 * and its references.
 *
 * A hint only: the server checks each part against the run it reads, and
 * answers in full whatever does not match. A change of the run's status is
 * read whole, so whatever happened around it is always read once more.
 */
export interface HeldInvestigation {
  // The run the card shows.
  runId: string;
  // The run's status when the card read it.
  runStatus: string;
  // The sequence of the newest of the run's events the card holds, if any.
  lastEventSequence?: number | undefined;
  // Whether the card holds the run's report (a completed run's).
  hasReport?: boolean | undefined;
}

// The most of a run's events the card is sent, and keeps.
export const MAX_INVESTIGATION_PANEL_EVENTS: number = 500;

// Longer than any run status: a value past it is not one.
const MAX_RUN_STATUS_LENGTH: number = 100;

/*
 * The hint a request carries, or null when it carries none the server can
 * use: anything malformed reads as nothing held, and the run is sent whole.
 */
export function parseHeldInvestigation(
  value: unknown,
): HeldInvestigation | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const held: Record<string, unknown> = value as Record<string, unknown>;
  const runId: unknown = held["runId"];
  const runStatus: unknown = held["runStatus"];

  if (
    typeof runId !== "string" ||
    !ObjectID.isValidUUID(runId) ||
    typeof runStatus !== "string" ||
    !runStatus ||
    runStatus.length > MAX_RUN_STATUS_LENGTH
  ) {
    return null;
  }

  const lastEventSequence: unknown = held["lastEventSequence"];

  return {
    runId: runId.toLowerCase(),
    runStatus,
    lastEventSequence:
      typeof lastEventSequence === "number" &&
      Number.isSafeInteger(lastEventSequence) &&
      lastEventSequence >= 0
        ? lastEventSequence
        : undefined,
    hasReport: held["hasReport"] === true,
  };
}
