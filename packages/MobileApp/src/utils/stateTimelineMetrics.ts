import type {
  AlertState,
  IncidentState,
  StateTimelineItem,
} from "../api/types";
import { isAcknowledged } from "./acknowledgedState";
import { findState, isResolvedState } from "./resolvedState";

function formatShortDuration(ms: number): string {
  const safeMs: number = Math.max(0, ms);
  const totalSeconds: number = Math.round(safeMs / 1000);
  if (totalSeconds < 60) {
    return `${Math.max(1, totalSeconds)}s`;
  }
  const totalMinutes: number = Math.round(totalSeconds / 60);
  if (totalMinutes < 60) {
    return `${totalMinutes}m`;
  }
  const hours: number = Math.floor(totalMinutes / 60);
  const minutes: number = totalMinutes % 60;
  if (hours < 24) {
    return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
  }
  const days: number = Math.floor(hours / 24);
  const remHours: number = hours % 24;
  return remHours > 0 ? `${days}d ${remHours}h` : `${days}d`;
}

function parseMs(iso?: string): number | null {
  if (!iso) {
    return null;
  }
  const parsed: number = Date.parse(iso);
  return Number.isFinite(parsed) ? parsed : null;
}

export interface ResponseTimelineSummary {
  timeToAcknowledge?: string;
  timeToResolve?: string;
  summaryText?: string;
}

/**
 * Computes compact MTTA / MTTR response metrics from a record's state timeline
 * so responders can immediately see how long acknowledgement and recovery took.
 */
export function computeResponseTimelineSummary(options: {
  startedAt?: string;
  timeline?: StateTimelineItem[];
  states?: Array<IncidentState | AlertState>;
}): ResponseTimelineSummary {
  const { startedAt, timeline, states } = options;
  if (!timeline || timeline.length === 0 || !states || states.length === 0) {
    return {};
  }

  const sorted: StateTimelineItem[] = [...timeline].sort(
    (a: StateTimelineItem, b: StateTimelineItem): number => {
      return (parseMs(a.createdAt) ?? 0) - (parseMs(b.createdAt) ?? 0);
    },
  );

  const startMs: number | null =
    parseMs(startedAt) ?? parseMs(sorted[0]?.createdAt);
  if (startMs === null) {
    return {};
  }

  let firstAckMs: number | null = null;
  let lastResolveMs: number | null = null;
  let wasResolved: boolean = false;

  for (const entry of sorted) {
    const stateId: string | undefined =
      entry.incidentState?._id ?? entry.alertState?._id;
    if (!stateId) {
      continue;
    }
    const meta: IncidentState | AlertState | undefined = findState(
      states,
      stateId,
    );
    const ts: number | null = parseMs(entry.createdAt);
    if (!meta || ts === null || ts < startMs) {
      continue;
    }
    if (isAcknowledged(states, meta) && firstAckMs === null) {
      firstAckMs = ts;
    }
    const resolved: boolean = isResolvedState(states, meta);
    if (resolved && !wasResolved) {
      lastResolveMs = ts;
    }
    wasResolved = resolved;
  }

  const timeToAcknowledge: string | undefined =
    firstAckMs !== null ? formatShortDuration(firstAckMs - startMs) : undefined;
  const timeToResolve: string | undefined =
    lastResolveMs !== null
      ? formatShortDuration(lastResolveMs - startMs)
      : undefined;

  const parts: string[] = [];
  if (timeToAcknowledge) {
    parts.push(`Acked in ${timeToAcknowledge}`);
  }
  if (timeToResolve) {
    parts.push(`Resolved in ${timeToResolve}`);
  }

  return {
    timeToAcknowledge,
    timeToResolve,
    summaryText: parts.length > 0 ? parts.join(" · ") : undefined,
  };
}
