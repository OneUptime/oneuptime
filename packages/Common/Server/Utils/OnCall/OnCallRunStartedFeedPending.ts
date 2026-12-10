import GlobalCache from "../../Infrastructure/GlobalCache";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";

/*
 * AN ON-CALL RUN WHOSE "STARTED" OR "WAITING" ENTRY IN ITS RECORD'S FEED
 * STILL NEEDS WRITING (#13627).
 *
 * Every policy run writes one entry to the feed of the incident, alert or
 * episode it pages about when it is created ("started paging" or "is not
 * paging yet"), and a held run writes "started paging" once its hold ends.
 * A failed feed write must never stop or delay paging, and a server that
 * stops right after the run's row is inserted - or after claiming a waiting
 * run - leaves the run to the stuck-run sweep (TimeoutStuckExecutions) and
 * the policy-run worker (ExecutePendingExecutions).
 *
 * When a write fails, or when the stuck-run sweep hands a run over to its
 * escalation, the run is marked here in Redis so the policy-run worker - in
 * one batched read per page, costing zero database queries on healthy runs -
 * checks whether the record's feed already has the entry and writes it once
 * if not. Forgotten as soon as the entry is written (or found in the feed),
 * or after ON_CALL_RUN_STARTED_FEED_MAX_TRIES failed tries so a broken feed
 * never loops forever or ends a paging run.
 *
 * Nothing here throws: a Redis that is down keeps nothing, and a handed-over
 * run whose first escalation rule has not run yet is still checked by
 * OnCallEscalationAdvance before it pages Level 1.
 */

export enum OnCallRunStartedFeedKind {
  Started = "Started",
  Waiting = "Waiting",
}

export interface OnCallRunStartedFeedPendingItem {
  kind: OnCallRunStartedFeedKind;
  failedTries: number;
  // When the run started (or began waiting), used for idempotency and postedAt.
  since?: Date | undefined;
  // For a waiting run started before its moment (WaitingRunsOnRecordChange).
  startedEarlyReason?: string | undefined;
}

export const ON_CALL_RUN_STARTED_FEED_MAX_TRIES: number = 10;

// Kept in Redis: moments in milliseconds since the epoch.
type KeptPendingFeed = {
  kind: string;
  failedTries: number;
  since?: number;
  startedEarlyReason?: string;
};

export class OnCallRunStartedFeedsPending {
  public readonly CACHE_NAMESPACE: string = "on-call-run-started-feed-pending";

  // Six hours: far past ON_CALL_RUN_STARTED_FEED_MAX_TRIES one-minute ticks.
  public readonly CACHE_EXPIRES_IN_SECONDS: number = 6 * 60 * 60;

  /*
   * Each run in `runIds` whose initial feed entry still needs writing, by
   * its id: one round trip for the whole page.
   */
  public async read(
    runIds: Array<ObjectID | null | undefined>,
  ): Promise<Map<string, OnCallRunStartedFeedPendingItem>> {
    const pending: Map<string, OnCallRunStartedFeedPendingItem> = new Map();
    const keys: Array<string> = runIds
      .filter((id: ObjectID | null | undefined): id is ObjectID => {
        return Boolean(id);
      })
      .map((id: ObjectID): string => {
        return id.toString();
      });

    if (keys.length === 0) {
      return pending;
    }

    try {
      const values: Array<string | null> = await GlobalCache.getStrings(
        this.CACHE_NAMESPACE,
        keys,
      );

      keys.forEach((key: string, index: number) => {
        const kept: OnCallRunStartedFeedPendingItem | null =
          this.fromCacheValue(values[index] || null);

        if (kept) {
          pending.set(key, kept);
        }
      });
    } catch (err) {
      logger.debug(
        `Could not read pending initial feed entries for a page of on-call runs: ${err}`,
      );
    }

    return pending;
  }

  // Marks a run so the worker retries writing its initial feed entry.
  public async remember(
    runId: ObjectID | null | undefined,
    item: OnCallRunStartedFeedPendingItem,
  ): Promise<void> {
    if (!runId) {
      return;
    }

    try {
      await GlobalCache.setString(
        this.CACHE_NAMESPACE,
        runId.toString(),
        this.toCacheValue(item),
        {
          expiresInSeconds: this.CACHE_EXPIRES_IN_SECONDS,
        },
      );
    } catch (err) {
      logger.debug(
        `Could not keep pending initial feed entry for on-call run ${runId.toString()}: ${err}`,
      );
    }
  }

  // Clears the mark once the entry is written, already present, or abandoned.
  public async forget(runId: ObjectID | null | undefined): Promise<void> {
    if (!runId) {
      return;
    }

    try {
      await GlobalCache.deleteKey(this.CACHE_NAMESPACE, runId.toString());
    } catch (err) {
      logger.debug(
        `Could not forget pending initial feed entry for on-call run ${runId.toString()}: ${err}`,
      );
    }
  }

  public toCacheValue(item: OnCallRunStartedFeedPendingItem): string {
    const sinceTime: number | undefined =
      item.since && !isNaN(new Date(item.since).getTime())
        ? new Date(item.since).getTime()
        : undefined;
    const startedEarlyReason: string | undefined =
      item.startedEarlyReason?.trim() || undefined;

    const kept: KeptPendingFeed = {
      kind: item.kind,
      failedTries: item.failedTries,
      ...(sinceTime !== undefined ? { since: sinceTime } : {}),
      ...(startedEarlyReason ? { startedEarlyReason: startedEarlyReason } : {}),
    };

    return JSON.stringify(kept);
  }

  // What was kept, or null for nothing or an unrecognised value.
  public fromCacheValue(
    value: string | null | undefined,
  ): OnCallRunStartedFeedPendingItem | null {
    if (!value) {
      return null;
    }

    try {
      const kept: Partial<KeptPendingFeed> = JSON.parse(
        value,
      ) as Partial<KeptPendingFeed>;

      if (
        !kept ||
        typeof kept !== "object" ||
        (kept.kind !== OnCallRunStartedFeedKind.Started &&
          kept.kind !== OnCallRunStartedFeedKind.Waiting) ||
        !Number.isInteger(kept.failedTries) ||
        (kept.failedTries as number) < 0
      ) {
        return null;
      }

      const since: Date | undefined =
        typeof kept.since === "number" &&
        Number.isFinite(kept.since) &&
        kept.since > 0
          ? new Date(kept.since)
          : undefined;
      const startedEarlyReason: string | undefined =
        typeof kept.startedEarlyReason === "string" &&
        kept.startedEarlyReason.trim().length > 0
          ? kept.startedEarlyReason.trim()
          : undefined;

      return {
        kind: kept.kind,
        failedTries: kept.failedTries as number,
        ...(since ? { since: since } : {}),
        ...(startedEarlyReason
          ? { startedEarlyReason: startedEarlyReason }
          : {}),
      };
    } catch {
      return null;
    }
  }
}

const OnCallRunStartedFeedPending: OnCallRunStartedFeedsPending =
  new OnCallRunStartedFeedsPending();

export default OnCallRunStartedFeedPending;
