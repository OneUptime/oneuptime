import OneUptimeDate from "../../../../Types/Date";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  ActiveVersionState,
  DEFAULT_ROLLBACK_ACTIVE_SILENCE_WINDOW_MS,
  DEFAULT_ROLLBACK_MAX_RECENT_VERSIONS,
  DEFAULT_ROLLBACK_MIN_CONFIRMATION_WINDOW_MS,
  DEFAULT_ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS,
  RecentVersionEntry,
  RollbackDetectionConfig,
  VersionTransitionKind,
  VersionTransitionResult,
  detectRollbackTransition,
} from "../../../../Types/Release/ReleaseHealth";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import { resolveTelemetryRetentionInDays } from "../../../../Types/Telemetry/TelemetryRetentionConfig";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import ChangeEventService from "../../../Services/ChangeEventService";
import type { TelemetryServiceMetadata } from "../../../Services/OpenTelemetryIngestService";
import InProcessMemo from "../../InProcessMemo";
import logger from "../../Logger";
import {
  DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
  ParsedChangeEventEntry,
  buildChangeEventDbRow,
} from "../ChangeEventRow";
import TelemetryFanInWriter from "../TelemetryFanInWriter";
import {
  KubernetesRolloutSignal,
  ServiceVersionSignal,
  buildKubernetesRolloutChangeEntry,
  buildServiceVersionChangeEntry,
  extractKubernetesRolloutSignal,
  extractServiceVersionSignal,
  isWorkloadServiceTelemetry,
  kubernetesRolloutScopeKey,
  readResourceAttribute,
  scopedValueKey,
  serviceVersionScopeKey,
} from "./TelemetryChangeSignals";

/*
 * Records the changes OneUptime sees in the telemetry it already receives:
 * a service that starts reporting a new service.version (or rolls back to a
 * previously seen version), and a Kubernetes Deployment whose pods start
 * running a new ReplicaSet (or roll back to a prior ReplicaSet). Each becomes
 * a change event, so deploys and rollbacks appear on every chart of the
 * service and in front of OneUptime AI when it investigates an incident,
 * without a pipeline having to post them.
 *
 * Called for every OTLP resource block the ingest workers resolve, so the
 * steady state must cost almost nothing: when the observed version matches the
 * scope's memoized active version within ACTIVE_HEARTBEAT_REFRESH_IN_MS, no
 * Redis call is made. Otherwise, Redis stores the scope's active-version state
 * (active version, activeLastSeenAtMs, monotonic transition sequence, bounded
 * recent version history, and any pending rollback candidate):
 *
 *   - First value ever seen -> baseline (no event emitted).
 *   - Brand-new (or expired past SEEN_TTL_IN_DAYS) value -> immediate deploy,
 *     guarded by an atomic per-sequence transition fence so concurrent workers
 *     emit exactly one ChangeEvent.
 *   - Previously-seen non-active value -> suppressed while the active version
 *     reported within ROLLBACK_ACTIVE_SILENCE_WINDOW_MS (rolling-deploy old
 *     pods / canary / blue-green traffic); once the active version has been
 *     silent and the returning version reports consecutively for
 *     ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS without any sighting of the active
 *     version, transitions and emits a Rollback (or roll-forward Deployment)
 *     ChangeEvent.
 *
 * Best effort by design: every failure is logged and swallowed, and the
 * ingest path never waits for it (observeResource).
 */

/*
 * How long a scope's active-version state and recent version history are kept
 * after their last sighting.
 */
export const SEEN_TTL_IN_DAYS: number = 30;

/*
 * The most changes one scope records in an hour. A service whose "version"
 * changes with every pod (a build timestamp, a hostname) is not deploying
 * every minute; past this, its changes are not recorded until the hour is
 * over.
 */
export const MAX_CHANGES_PER_SCOPE_PER_HOUR: number = 6;

/*
 * How long this process keeps a scope's active-version memo entry.
 */
export const SEEN_MEMO_TTL_IN_MS: number = 10 * 60 * 1000;
export const SEEN_MEMO_MAX_ENTRIES: number = 50_000;

/*
 * How often a worker refreshes activeLastSeenAtMs in Redis during steady-state
 * traffic on the same active version. Keeps silence-window tracking accurate
 * while skipping Redis on the vast majority of OTLP batches.
 */
export const ACTIVE_HEARTBEAT_REFRESH_IN_MS: number = 60 * 1000;

export const ROLLBACK_ACTIVE_SILENCE_WINDOW_MS: number =
  DEFAULT_ROLLBACK_ACTIVE_SILENCE_WINDOW_MS;
export const ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS: number =
  DEFAULT_ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS;
export const ROLLBACK_MIN_CONFIRMATION_WINDOW_MS: number =
  DEFAULT_ROLLBACK_MIN_CONFIRMATION_WINDOW_MS;
export const ROLLBACK_MAX_RECENT_VERSIONS: number =
  DEFAULT_ROLLBACK_MAX_RECENT_VERSIONS;

export const CHANGE_DETECTION_SEEN_NAMESPACE: string = "change-detection-seen";
export const CHANGE_DETECTION_LATEST_NAMESPACE: string =
  "change-detection-latest";
export const CHANGE_DETECTION_TRANSITION_NAMESPACE: string =
  "change-detection-transition";
export const CHANGE_DETECTION_COUNT_NAMESPACE: string =
  "change-detection-count";

export interface ObserveResourceData {
  projectId: ObjectID;
  // What the resource block resolved to (OtelIngestBaseService.resolveTelemetryResource).
  metadata: TelemetryServiceMetadata;
  // The block's raw OTLP resource attributes.
  attributes: JSONArray;
  kubernetesClusterId?: ObjectID | null | undefined;
  // When the telemetry arrived; now when unknown.
  observedAt?: Date | string | null | undefined;
  // Optional override for rollback hysteresis windows (mainly for tests/tuning).
  rollbackConfig?: Partial<RollbackDetectionConfig> | undefined;
}

interface ActiveScopeMemo {
  activeVersion: string;
  lastSyncedAtMs: number;
}

interface ClaimedTransition {
  previousValue: string;
  isRollback: boolean;
  sequence: number;
}

function isValidRecentVersionEntry(
  value: unknown,
): value is RecentVersionEntry {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const record: JSONObject = value as JSONObject;

  return (
    typeof record["version"] === "string" &&
    record["version"].trim() !== "" &&
    typeof record["firstSeenAtMs"] === "number" &&
    Number.isFinite(record["firstSeenAtMs"]) &&
    typeof record["lastSeenAtMs"] === "number" &&
    Number.isFinite(record["lastSeenAtMs"]) &&
    typeof record["firstSequence"] === "number" &&
    Number.isFinite(record["firstSequence"])
  );
}

/*
 * Parse ActiveVersionState stored in Redis. Tolerates legacy plain-string
 * values written before active-version state tracking shipped, seamlessly
 * upgrading them on read.
 */
export function parseActiveVersionState(
  raw: string | null,
  fallbackTimeMs: number,
): ActiveVersionState | null {
  if (!raw || raw.trim() === "") {
    return null;
  }

  const trimmed: string = raw.trim();

  if (trimmed.startsWith("{")) {
    try {
      const parsed: unknown = JSON.parse(trimmed);

      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        const record: JSONObject = parsed as JSONObject;
        const activeVersion: unknown = record["activeVersion"];
        const activeSinceMs: unknown = record["activeSinceMs"];
        const activeLastSeenAtMs: unknown = record["activeLastSeenAtMs"];
        const sequence: unknown = record["sequence"];
        const recentRaw: unknown = record["recentVersions"];

        if (
          typeof activeVersion === "string" &&
          activeVersion.trim() !== "" &&
          typeof activeSinceMs === "number" &&
          Number.isFinite(activeSinceMs) &&
          typeof activeLastSeenAtMs === "number" &&
          Number.isFinite(activeLastSeenAtMs) &&
          typeof sequence === "number" &&
          Number.isFinite(sequence) &&
          Array.isArray(recentRaw)
        ) {
          const recentVersions: Array<RecentVersionEntry> = recentRaw.filter(
            isValidRecentVersionEntry,
          );

          const rawCandidate: unknown = record["candidate"];
          let candidate: ActiveVersionState["candidate"] = undefined;

          if (
            rawCandidate &&
            typeof rawCandidate === "object" &&
            !Array.isArray(rawCandidate)
          ) {
            const candidateObj: JSONObject = rawCandidate as JSONObject;
            if (
              typeof candidateObj["version"] === "string" &&
              candidateObj["version"].trim() !== "" &&
              typeof candidateObj["firstObservedAtMs"] === "number" &&
              Number.isFinite(candidateObj["firstObservedAtMs"]) &&
              typeof candidateObj["lastObservedAtMs"] === "number" &&
              Number.isFinite(candidateObj["lastObservedAtMs"]) &&
              typeof candidateObj["observationCount"] === "number" &&
              Number.isFinite(candidateObj["observationCount"])
            ) {
              candidate = {
                version: candidateObj["version"],
                firstObservedAtMs: candidateObj["firstObservedAtMs"],
                lastObservedAtMs: candidateObj["lastObservedAtMs"],
                observationCount: candidateObj["observationCount"],
              };
            }
          }

          return {
            activeVersion,
            activeSinceMs,
            activeLastSeenAtMs,
            sequence,
            recentVersions,
            ...(candidate ? { candidate } : {}),
          };
        }
      }
    } catch {
      // Fall through and treat non-JSON string as legacy plain version value.
    }
  }

  return {
    activeVersion: trimmed,
    activeSinceMs: fallbackTimeMs,
    activeLastSeenAtMs: fallbackTimeMs,
    sequence: 1,
    recentVersions: [
      {
        version: trimmed,
        firstSeenAtMs: fallbackTimeMs,
        lastSeenAtMs: fallbackTimeMs,
        firstSequence: 1,
      },
    ],
  };
}

export default class TelemetryChangeDetector {
  private static activeVersionMemo: InProcessMemo<ActiveScopeMemo> =
    new InProcessMemo<ActiveScopeMemo>({
      ttlInMs: SEEN_MEMO_TTL_IN_MS,
      maxEntries: SEEN_MEMO_MAX_ENTRIES,
    });

  // Scopes this process already warned about, so a noisy one logs once an hour.
  private static warnedNoisyScopes: InProcessMemo<true> =
    new InProcessMemo<true>({
      ttlInMs: 60 * 60 * 1000,
      maxEntries: 10_000,
    });

  /*
   * The ingest path's entry point: starts the check and returns at once.
   * Never throws and never delays ingest.
   */
  public static observeResource(data: ObserveResourceData): void {
    TelemetryChangeDetector.observe(data).catch((error: unknown) => {
      logger.debug(
        `Change detection skipped a resource block: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    });
  }

  // The check itself, awaitable for tests. Resolves when its rows are stored.
  public static async observe(data: ObserveResourceData): Promise<void> {
    const time: Date = TelemetryChangeDetector.getObservedAt(data.observedAt);
    const isService: boolean =
      data.metadata.primaryEntityType === ServiceType.OpenTelemetry;

    const writes: Array<Promise<void>> = [];

    if (isService) {
      const versionSignal: ServiceVersionSignal | null =
        extractServiceVersionSignal(data.attributes);

      if (versionSignal) {
        writes.push(
          TelemetryChangeDetector.detectServiceVersionChange({
            data,
            signal: versionSignal,
            time,
          }),
        );
      }
    }

    const rolloutSignal: KubernetesRolloutSignal | null =
      extractKubernetesRolloutSignal(data.attributes);

    /*
     * A service's block reports a rollout only when it is the workload's
     * own telemetry; another would file the rollout under the wrong service
     * (isWorkloadServiceTelemetry). A block that resolved to no service
     * reports it as the cluster's.
     */
    if (
      rolloutSignal &&
      (!isService ||
        isWorkloadServiceTelemetry({
          attributes: data.attributes,
          serviceName: data.metadata.serviceName,
          signal: rolloutSignal,
        }))
    ) {
      writes.push(
        TelemetryChangeDetector.detectKubernetesRollout({
          data,
          signal: rolloutSignal,
          time,
          isService,
        }),
      );
    }

    await Promise.all(writes);
  }

  // Forget what this process checked; tests start each case clean with it.
  public static resetMemo(): void {
    TelemetryChangeDetector.activeVersionMemo =
      new InProcessMemo<ActiveScopeMemo>({
        ttlInMs: SEEN_MEMO_TTL_IN_MS,
        maxEntries: SEEN_MEMO_MAX_ENTRIES,
      });
    TelemetryChangeDetector.warnedNoisyScopes = new InProcessMemo<true>({
      ttlInMs: 60 * 60 * 1000,
      maxEntries: 10_000,
    });
  }

  private static async detectServiceVersionChange(input: {
    data: ObserveResourceData;
    signal: ServiceVersionSignal;
    time: Date;
  }): Promise<void> {
    const { data, signal, time } = input;

    const scopeKey: string = serviceVersionScopeKey({
      projectId: data.projectId,
      serviceId: data.metadata.primaryEntityId,
      environment: signal.environment,
    });

    const claimed: ClaimedTransition | null =
      await TelemetryChangeDetector.observeScopeTransition({
        scopeKey,
        value: signal.version,
        observedAtMs: time.getTime(),
        rollbackConfig: data.rollbackConfig,
      });

    if (!claimed) {
      return;
    }

    if (!(await TelemetryChangeDetector.isWithinHourlyBudget(scopeKey))) {
      return;
    }

    const entry: ParsedChangeEventEntry = buildServiceVersionChangeEntry({
      serviceName: data.metadata.serviceName,
      signal,
      previousVersion: claimed.previousValue,
      time,
      isRollback: claimed.isRollback,
    });

    await TelemetryChangeDetector.write({
      entry,
      projectId: data.projectId,
      serviceMetadata: data.metadata,
      dedupKey: `${scopedValueKey(scopeKey, signal.version)}:${claimed.sequence}`,
    });
  }

  private static async detectKubernetesRollout(input: {
    data: ObserveResourceData;
    signal: KubernetesRolloutSignal;
    time: Date;
    isService: boolean;
  }): Promise<void> {
    const { data, signal, time } = input;

    const scopeKey: string = kubernetesRolloutScopeKey({
      projectId: data.projectId,
      kubernetesClusterId: data.kubernetesClusterId,
      signal,
    });

    const claimed: ClaimedTransition | null =
      await TelemetryChangeDetector.observeScopeTransition({
        scopeKey,
        value: signal.replicaSetName,
        observedAtMs: time.getTime(),
        rollbackConfig: data.rollbackConfig,
      });

    if (!claimed) {
      return;
    }

    if (!(await TelemetryChangeDetector.isWithinHourlyBudget(scopeKey))) {
      return;
    }

    const entry: ParsedChangeEventEntry = buildKubernetesRolloutChangeEntry({
      signal,
      previousReplicaSetName: claimed.previousValue,
      kubernetesClusterId: data.kubernetesClusterId,
      serviceVersion: readResourceAttribute(data.attributes, "service.version"),
      time,
      isRollback: claimed.isRollback,
    });

    await TelemetryChangeDetector.write({
      entry,
      projectId: data.projectId,
      // A rollout is the service's when the block resolved to one.
      serviceMetadata: input.isService ? data.metadata : null,
      dedupKey: `${scopedValueKey(scopeKey, signal.replicaSetName)}:${claimed.sequence}`,
    });
  }

  /*
   * Evaluate an observed version/ReplicaSet against the scope's active-version
   * state in Redis. Returns the claimed deploy or rollback transition for the
   * winning worker only, or null for baselines, steady-state traffic, rolling-
   * deploy overlap, pending rollback candidates, and duplicate concurrent claims.
   */
  private static async observeScopeTransition(data: {
    scopeKey: string;
    value: string;
    observedAtMs: number;
    rollbackConfig?: Partial<RollbackDetectionConfig> | undefined;
  }): Promise<ClaimedTransition | null> {
    const memo: ActiveScopeMemo | undefined =
      TelemetryChangeDetector.activeVersionMemo.get(data.scopeKey);

    if (
      memo &&
      memo.activeVersion === data.value &&
      Math.abs(data.observedAtMs - memo.lastSyncedAtMs) <
        ACTIVE_HEARTBEAT_REFRESH_IN_MS
    ) {
      return null;
    }

    const ttl: { expiresInSeconds: number } = {
      expiresInSeconds: OneUptimeDate.getSecondsInDays(SEEN_TTL_IN_DAYS),
    };
    const versionRetentionMs: number =
      data.rollbackConfig?.versionRetentionMs ??
      OneUptimeDate.getSecondsInDays(SEEN_TTL_IN_DAYS) * 1000;
    const config: Partial<RollbackDetectionConfig> = {
      activeSilenceWindowMs: ROLLBACK_ACTIVE_SILENCE_WINDOW_MS,
      minConsecutiveObservations: ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS,
      minConfirmationWindowMs: ROLLBACK_MIN_CONFIRMATION_WINDOW_MS,
      maxRecentVersions: ROLLBACK_MAX_RECENT_VERSIONS,
      ...data.rollbackConfig,
      versionRetentionMs,
    };

    for (let attempt: number = 0; attempt < 2; attempt++) {
      const rawState: string | null = await GlobalCache.getString(
        CHANGE_DETECTION_LATEST_NAMESPACE,
        data.scopeKey,
      );
      const currentState: ActiveVersionState | null = parseActiveVersionState(
        rawState,
        data.observedAtMs,
      );

      const transition: VersionTransitionResult = detectRollbackTransition({
        state: currentState,
        observedVersion: data.value,
        observedAtMs: data.observedAtMs,
        config,
      });

      if (transition.kind === VersionTransitionKind.Baseline) {
        const created: boolean = await GlobalCache.setStringIfNotExists(
          CHANGE_DETECTION_LATEST_NAMESPACE,
          data.scopeKey,
          JSON.stringify(transition.nextState),
          ttl,
        );

        if (created) {
          TelemetryChangeDetector.activeVersionMemo.set(data.scopeKey, {
            activeVersion: data.value,
            lastSyncedAtMs: data.observedAtMs,
          });
          return null;
        }

        // Another worker wrote the baseline concurrently; re-read on next pass.
        continue;
      }

      if (!transition.shouldEmitEvent) {
        if (transition.stateChanged) {
          await GlobalCache.setString(
            CHANGE_DETECTION_LATEST_NAMESPACE,
            data.scopeKey,
            JSON.stringify(transition.nextState),
            ttl,
          );
        } else {
          await GlobalCache.extendExpiry(
            CHANGE_DETECTION_LATEST_NAMESPACE,
            data.scopeKey,
            ttl,
          );
        }

        if (data.value === transition.nextState.activeVersion) {
          TelemetryChangeDetector.activeVersionMemo.set(data.scopeKey, {
            activeVersion: transition.nextState.activeVersion,
            lastSyncedAtMs: data.observedAtMs,
          });
        }

        return null;
      }

      /*
       * Atomic per-sequence transition fence: at most one worker advances the
       * scope from currentState.sequence -> currentState.sequence + 1.
       */
      const fenceKey: string = `${data.scopeKey}:${currentState!.sequence}`;
      const claimedFence: boolean = await GlobalCache.setStringIfNotExists(
        CHANGE_DETECTION_TRANSITION_NAMESPACE,
        fenceKey,
        data.value,
        ttl,
      );

      if (!claimedFence) {
        const winnerValue: string | null = await GlobalCache.getString(
          CHANGE_DETECTION_TRANSITION_NAMESPACE,
          fenceKey,
        );

        if (winnerValue === data.value) {
          TelemetryChangeDetector.activeVersionMemo.set(data.scopeKey, {
            activeVersion: data.value,
            lastSyncedAtMs: data.observedAtMs,
          });
          return null;
        }

        // Another worker transitioned to a different version; re-read state.
        continue;
      }

      await GlobalCache.setString(
        CHANGE_DETECTION_LATEST_NAMESPACE,
        data.scopeKey,
        JSON.stringify(transition.nextState),
        ttl,
      );

      TelemetryChangeDetector.activeVersionMemo.set(data.scopeKey, {
        activeVersion: data.value,
        lastSyncedAtMs: data.observedAtMs,
      });

      if (!transition.previousVersion) {
        return null;
      }

      return {
        previousValue: transition.previousVersion,
        isRollback: transition.isRollback,
        sequence: transition.nextState.sequence,
      };
    }

    return null;
  }

  private static async isWithinHourlyBudget(
    scopeKey: string,
  ): Promise<boolean> {
    const hour: number = Math.floor(
      OneUptimeDate.getCurrentDate().getTime() / (60 * 60 * 1000),
    );

    const count: number = await GlobalCache.incrementWithExpiry(
      CHANGE_DETECTION_COUNT_NAMESPACE,
      `${scopeKey}:${hour}`,
      { expiresInSeconds: 60 * 60 },
    );

    if (count <= MAX_CHANGES_PER_SCOPE_PER_HOUR) {
      return true;
    }

    if (!TelemetryChangeDetector.warnedNoisyScopes.get(scopeKey)) {
      TelemetryChangeDetector.warnedNoisyScopes.set(scopeKey, true);
      logger.warn(
        `Change detection: a resource reported more than ${MAX_CHANGES_PER_SCOPE_PER_HOUR} new versions or ReplicaSets this hour; not recording more until the hour is over (scope ${scopeKey}).`,
      );
    }

    return false;
  }

  private static async write(data: {
    entry: ParsedChangeEventEntry;
    projectId: ObjectID;
    serviceMetadata: TelemetryServiceMetadata | null;
    dedupKey: string;
  }): Promise<void> {
    const retentionDays: number = data.serviceMetadata
      ? resolveTelemetryRetentionInDays({
          pillar: "metrics",
          serviceConfig: data.serviceMetadata.serviceRetentionConfig,
          serviceRetentionInDays: data.serviceMetadata.serviceRetentionInDays,
          projectConfig: data.serviceMetadata.projectRetentionConfig,
          projectRetentionInDays: data.serviceMetadata.projectRetentionInDays,
        })
      : DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS;

    const row: JSONObject = buildChangeEventDbRow({
      parsed: data.entry,
      projectId: data.projectId,
      serviceMetadata: data.serviceMetadata,
      retentionDays,
    });

    /*
     * Its own token, not the ingest job's: a retried job claims nothing it
     * claimed before, so a row this attempt writes is never one the last
     * attempt landed under the job's token.
     */
    const submission: { flushed: Promise<void> } =
      await TelemetryFanInWriter.submit(ChangeEventService, [row], {
        dedupToken: `change-detection:${data.dedupKey}`,
      });

    await submission.flushed;
  }

  private static getObservedAt(value: Date | string | null | undefined): Date {
    if (value) {
      const date: Date = value instanceof Date ? value : new Date(value);

      if (!Number.isNaN(date.getTime())) {
        return date;
      }
    }

    return OneUptimeDate.getCurrentDate();
  }
}
