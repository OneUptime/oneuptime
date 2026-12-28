/*
 * First-class Release lifecycle domain types and pure health/rollback math.
 *
 * Kept database- and framework-free so every calculation (adoption curves,
 * crash-free session/request rates, release status derivation, and active-
 * version rollback detection with dominance/hysteresis protection) can be
 * shared between telemetry ingest, ClickHouse analyzers, APIs, and tests.
 */

export enum ReleaseStatus {
  RollingOut = "RollingOut",
  Healthy = "Healthy",
  Degraded = "Degraded",
  RolledBack = "RolledBack",
}

export interface ReleaseCommitManifest {
  version: string;
  previousVersion?: string | undefined;
  commitSha?: string | undefined;
  previousCommitSha?: string | undefined;
  commitCount?: number | undefined;
  pullRequestNumbers: Array<number>;
  branch?: string | undefined;
  repositoryUrl?: string | undefined;
  environment?: string | undefined;
  deployedAt: Date;
  source?: string | undefined;
  releaseTag?: string | undefined;
  releaseUrl?: string | undefined;
}

export interface ReleaseAdoptionPoint {
  bucketStart: Date;
  bucketEnd: Date;
  releaseSpanCount: number;
  totalSpanCount: number;
  spanAdoptionPercentage: number | null;
  releaseSessionCount: number;
  totalSessionCount: number;
  sessionAdoptionPercentage: number | null;
  /*
   * Primary adoption percentage for this bucket: session adoption when RUM
   * sessions exist in the bucket, falling back to span adoption when only
   * trace spans exist, or null when no traffic was observed at all.
   */
  adoptionPercentage: number | null;
}

export interface ReleaseAdoptionCurve {
  version: string;
  windowStart: Date;
  windowEnd: Date;
  bucketSizeInMinutes: number;
  points: Array<ReleaseAdoptionPoint>;
  currentAdoptionPercentage: number | null;
  peakAdoptionPercentage: number | null;
}

export interface ReleaseCrashFreeMetrics {
  totalSessions: number;
  crashedSessions: number;
  // 0..100 percentage, or null when totalSessions === 0.
  crashFreeSessionRate: number | null;
  totalRequests: number;
  errorRequests: number;
  // 0..100 percentage, or null when totalRequests === 0.
  crashFreeRequestRate: number | null;
  unhandledExceptionCount: number;
  newExceptionCount: number;
}

export interface ReleaseHealthThresholds {
  // Minimum adoption % required to treat a release as fully rolled out.
  healthyAdoptionMinPercentage?: number | undefined;
  // Crash-free session rate strictly below this marks the release Degraded.
  degradedCrashFreeSessionRateThreshold?: number | undefined;
  // Crash-free request rate strictly below this marks the release Degraded.
  degradedCrashFreeRequestRateThreshold?: number | undefined;
  // Minimum session samples before crashFreeSessionRate can degrade status.
  minSessionSamplesForHealth?: number | undefined;
  // Minimum request samples before crashFreeRequestRate can degrade status.
  minRequestSamplesForHealth?: number | undefined;
  // Unhandled exception count at or above this marks the release Degraded.
  degradedUnhandledExceptionThreshold?: number | undefined;
  // New exception group count at or above this marks the release Degraded.
  degradedNewExceptionThreshold?: number | undefined;
}

export interface ReleaseStatusDerivation {
  status: ReleaseStatus;
  reasons: Array<string>;
}

export interface ReleaseHealthSummary {
  version: string;
  status: ReleaseStatus;
  manifest: ReleaseCommitManifest;
  adoptionPercentage: number | null;
  spanAdoptionPercentage: number | null;
  sessionAdoptionPercentage: number | null;
  crashFreeMetrics: ReleaseCrashFreeMetrics;
  adoptionCurve: ReleaseAdoptionCurve;
  healthReasons: Array<string>;
  isRolledBack: boolean;
  rolledBackAt?: Date | undefined;
  rolledBackToVersion?: string | undefined;
  windowStart: Date;
  windowEnd: Date;
}

export const DEFAULT_HEALTHY_ADOPTION_MIN_PERCENTAGE: number = 90;
export const DEFAULT_DEGRADED_CRASH_FREE_SESSION_RATE_THRESHOLD: number = 99;
export const DEFAULT_DEGRADED_CRASH_FREE_REQUEST_RATE_THRESHOLD: number = 99;
export const DEFAULT_MIN_SESSION_SAMPLES_FOR_HEALTH: number = 10;
export const DEFAULT_MIN_REQUEST_SAMPLES_FOR_HEALTH: number = 20;
export const DEFAULT_DEGRADED_UNHANDLED_EXCEPTION_THRESHOLD: number = 10;
export const DEFAULT_DEGRADED_NEW_EXCEPTION_THRESHOLD: number = 3;

// Default rollback detection hysteresis parameters.
export const DEFAULT_ROLLBACK_ACTIVE_SILENCE_WINDOW_MS: number = 5 * 60 * 1000;
export const DEFAULT_ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS: number = 3;
export const DEFAULT_ROLLBACK_MIN_CONFIRMATION_WINDOW_MS: number = 0;
export const DEFAULT_ROLLBACK_VERSION_RETENTION_MS: number =
  30 * 24 * 60 * 60 * 1000;
export const DEFAULT_ROLLBACK_MAX_RECENT_VERSIONS: number = 20;

export interface RecentVersionEntry {
  version: string;
  firstSeenAtMs: number;
  lastSeenAtMs: number;
  // Monotonic order in which versions were first observed for this scope.
  firstSequence: number;
}

export interface ActiveVersionCandidate {
  version: string;
  firstObservedAtMs: number;
  lastObservedAtMs: number;
  observationCount: number;
}

export interface ActiveVersionState {
  activeVersion: string;
  activeSinceMs: number;
  activeLastSeenAtMs: number;
  // Monotonically incremented on baseline and on every confirmed transition.
  sequence: number;
  recentVersions: Array<RecentVersionEntry>;
  candidate?: ActiveVersionCandidate | undefined;
}

export interface RollbackDetectionConfig {
  // Active version must be silent for at least this long before rollback confirms.
  activeSilenceWindowMs: number;
  // Consecutive post-silence sightings of the returning version required to confirm.
  minConsecutiveObservations: number;
  // Optional elapsed span required between first and confirming candidate sightings.
  minConfirmationWindowMs: number;
  // Non-active versions unseen for longer than this are forgotten.
  versionRetentionMs: number;
  // Cap on distinct recent versions retained per scope.
  maxRecentVersions: number;
}

export enum VersionTransitionKind {
  Baseline = "baseline",
  None = "none",
  PendingRollback = "pending_rollback",
  Deploy = "deploy",
  Rollback = "rollback",
}

export interface VersionTransitionResult {
  kind: VersionTransitionKind;
  isRollback: boolean;
  shouldEmitEvent: boolean;
  version: string;
  previousVersion: string | null;
  nextState: ActiveVersionState;
  stateChanged: boolean;
}

function roundToTwoDecimals(value: number): number {
  return Math.round(value * 100) / 100;
}

/*
 * Adoption percentage of a release within a population (spans or sessions).
 * Returns null when totalCount is zero or non-finite so callers never mistake
 * "no traffic" for 0% adoption.
 */
export function computeAdoptionPercentage(
  releaseCount: number,
  totalCount: number,
): number | null {
  if (
    !Number.isFinite(releaseCount) ||
    !Number.isFinite(totalCount) ||
    totalCount <= 0
  ) {
    return null;
  }

  const clampedRelease: number = Math.min(
    totalCount,
    Math.max(0, releaseCount),
  );

  return roundToTwoDecimals((clampedRelease / totalCount) * 100);
}

/*
 * Crash-free percentage for sessions or requests: ((total - failed) / total) * 100.
 * Returns null when totalCount is zero or non-finite.
 */
export function computeCrashFreeRate(
  totalCount: number,
  failedCount: number,
): number | null {
  if (
    !Number.isFinite(totalCount) ||
    !Number.isFinite(failedCount) ||
    totalCount <= 0
  ) {
    return null;
  }

  const clampedFailed: number = Math.min(totalCount, Math.max(0, failedCount));

  return roundToTwoDecimals(((totalCount - clampedFailed) / totalCount) * 100);
}

/*
 * Derive the lifecycle status of a release from rollback markers, crash-free
 * metrics, exception spikes, and rollout adoption percentage.
 *
 * Precedence:
 *   1. RolledBack  — an explicit or detected rollback superseded this release.
 *   2. Degraded    — crash-free rate or exception counts breached thresholds
 *                    (even during partial rollout / canary).
 *   3. RollingOut  — no traffic yet, or adoption below healthyAdoptionMinPercentage.
 *   4. Healthy     — adopted at or above threshold with healthy crash-free rates.
 */
export function deriveReleaseStatus(input: {
  adoptionPercentage: number | null;
  crashFreeMetrics: ReleaseCrashFreeMetrics;
  isRolledBack: boolean;
  rolledBackToVersion?: string | undefined;
  thresholds?: ReleaseHealthThresholds | undefined;
}): ReleaseStatusDerivation {
  const healthyAdoptionMin: number =
    input.thresholds?.healthyAdoptionMinPercentage ??
    DEFAULT_HEALTHY_ADOPTION_MIN_PERCENTAGE;
  const sessionRateThreshold: number =
    input.thresholds?.degradedCrashFreeSessionRateThreshold ??
    DEFAULT_DEGRADED_CRASH_FREE_SESSION_RATE_THRESHOLD;
  const requestRateThreshold: number =
    input.thresholds?.degradedCrashFreeRequestRateThreshold ??
    DEFAULT_DEGRADED_CRASH_FREE_REQUEST_RATE_THRESHOLD;
  const minSessionSamples: number =
    input.thresholds?.minSessionSamplesForHealth ??
    DEFAULT_MIN_SESSION_SAMPLES_FOR_HEALTH;
  const minRequestSamples: number =
    input.thresholds?.minRequestSamplesForHealth ??
    DEFAULT_MIN_REQUEST_SAMPLES_FOR_HEALTH;
  const unhandledThreshold: number =
    input.thresholds?.degradedUnhandledExceptionThreshold ??
    DEFAULT_DEGRADED_UNHANDLED_EXCEPTION_THRESHOLD;
  const newExceptionThreshold: number =
    input.thresholds?.degradedNewExceptionThreshold ??
    DEFAULT_DEGRADED_NEW_EXCEPTION_THRESHOLD;

  const { crashFreeMetrics } = input;
  const degradationReasons: Array<string> = [];

  if (
    crashFreeMetrics.totalSessions >= minSessionSamples &&
    crashFreeMetrics.crashFreeSessionRate !== null &&
    crashFreeMetrics.crashFreeSessionRate < sessionRateThreshold
  ) {
    degradationReasons.push(
      `Crash-free session rate is ${crashFreeMetrics.crashFreeSessionRate}% (below ${sessionRateThreshold}% across ${crashFreeMetrics.totalSessions} sessions).`,
    );
  }

  if (
    crashFreeMetrics.totalRequests >= minRequestSamples &&
    crashFreeMetrics.crashFreeRequestRate !== null &&
    crashFreeMetrics.crashFreeRequestRate < requestRateThreshold
  ) {
    degradationReasons.push(
      `Crash-free request rate is ${crashFreeMetrics.crashFreeRequestRate}% (below ${requestRateThreshold}% across ${crashFreeMetrics.totalRequests} requests).`,
    );
  }

  if (crashFreeMetrics.unhandledExceptionCount >= unhandledThreshold) {
    degradationReasons.push(
      `${crashFreeMetrics.unhandledExceptionCount} unhandled exception(s) observed in this release (threshold: ${unhandledThreshold}).`,
    );
  }

  if (crashFreeMetrics.newExceptionCount >= newExceptionThreshold) {
    degradationReasons.push(
      `${crashFreeMetrics.newExceptionCount} new exception group(s) introduced in this release (threshold: ${newExceptionThreshold}).`,
    );
  }

  if (input.isRolledBack) {
    const rollbackReason: string = input.rolledBackToVersion
      ? `Release was rolled back to version ${input.rolledBackToVersion}.`
      : "Release was rolled back.";

    return {
      status: ReleaseStatus.RolledBack,
      reasons: [rollbackReason, ...degradationReasons],
    };
  }

  if (degradationReasons.length > 0) {
    return {
      status: ReleaseStatus.Degraded,
      reasons: degradationReasons,
    };
  }

  if (input.adoptionPercentage === null) {
    return {
      status: ReleaseStatus.RollingOut,
      reasons: ["No live telemetry traffic observed yet for this release."],
    };
  }

  if (input.adoptionPercentage < healthyAdoptionMin) {
    return {
      status: ReleaseStatus.RollingOut,
      reasons: [
        `Release adoption is ${input.adoptionPercentage}% (rolling out toward ${healthyAdoptionMin}%).`,
      ],
    };
  }

  return {
    status: ReleaseStatus.Healthy,
    reasons: [
      `Release adoption is ${input.adoptionPercentage}% with healthy crash-free rates.`,
    ],
  };
}

function resolveRollbackConfig(
  overrides?: Partial<RollbackDetectionConfig> | undefined,
): RollbackDetectionConfig {
  return {
    activeSilenceWindowMs: Math.max(
      0,
      overrides?.activeSilenceWindowMs ??
        DEFAULT_ROLLBACK_ACTIVE_SILENCE_WINDOW_MS,
    ),
    minConsecutiveObservations: Math.max(
      1,
      Math.floor(
        overrides?.minConsecutiveObservations ??
          DEFAULT_ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS,
      ),
    ),
    minConfirmationWindowMs: Math.max(
      0,
      overrides?.minConfirmationWindowMs ??
        DEFAULT_ROLLBACK_MIN_CONFIRMATION_WINDOW_MS,
    ),
    versionRetentionMs: Math.max(
      1,
      overrides?.versionRetentionMs ?? DEFAULT_ROLLBACK_VERSION_RETENTION_MS,
    ),
    maxRecentVersions: Math.max(
      2,
      Math.floor(
        overrides?.maxRecentVersions ?? DEFAULT_ROLLBACK_MAX_RECENT_VERSIONS,
      ),
    ),
  };
}

function pruneRecentVersions(data: {
  entries: Array<RecentVersionEntry>;
  activeVersion: string;
  observedAtMs: number;
  retentionMs: number;
  maxEntries: number;
}): { entries: Array<RecentVersionEntry>; pruned: boolean } {
  let pruned: boolean = false;
  const kept: Array<RecentVersionEntry> = [];

  for (const entry of data.entries) {
    const isExpired: boolean =
      entry.version !== data.activeVersion &&
      data.observedAtMs - entry.lastSeenAtMs > data.retentionMs;

    if (isExpired) {
      pruned = true;
      continue;
    }

    kept.push({ ...entry });
  }

  if (kept.length > data.maxEntries) {
    /*
     * Drop the oldest non-active entries first so the active version is never
     * evicted from its own history.
     */
    const activeEntries: Array<RecentVersionEntry> = kept.filter(
      (entry: RecentVersionEntry): boolean => {
        return entry.version === data.activeVersion;
      },
    );
    const otherEntries: Array<RecentVersionEntry> = kept
      .filter((entry: RecentVersionEntry): boolean => {
        return entry.version !== data.activeVersion;
      })
      .sort((a: RecentVersionEntry, b: RecentVersionEntry): number => {
        return b.lastSeenAtMs - a.lastSeenAtMs;
      })
      .slice(0, Math.max(0, data.maxEntries - activeEntries.length));

    return {
      entries: [...activeEntries, ...otherEntries].sort(
        (a: RecentVersionEntry, b: RecentVersionEntry): number => {
          return a.firstSequence - b.firstSequence;
        },
      ),
      pruned: true,
    };
  }

  return { entries: kept, pruned };
}

/*
 * Pure active-version transition and rollback state machine.
 *
 * Solves the 30-day write-once SET NX rollback blind spot while suppressing
 * rolling-deploy and canary/blue-green flapping:
 *
 *   - First sighting for a scope -> Baseline (no event emitted).
 *   - Sighting of the active version -> Refreshes activeLastSeenAtMs and
 *     cancels any pending rollback candidate (active pods are still live).
 *   - Sighting of a brand-new (or expired) version -> Immediate Deploy event.
 *   - Sighting of a previously-seen non-active version:
 *       * While activeVersion was seen within activeSilenceWindowMs ->
 *         rolling-deploy straggler or concurrent canary; suppressed without
 *         accumulating confirmation count.
 *       * Once activeVersion has been silent >= activeSilenceWindowMs ->
 *         accumulates consecutive sightings of the returning version. Once
 *         minConsecutiveObservations and minConfirmationWindowMs are met,
 *         promotes it to activeVersion and emits Rollback (when returning to
 *         an older version) or Deploy (when rolling forward again).
 */
export function detectRollbackTransition(input: {
  state: ActiveVersionState | null;
  observedVersion: string;
  observedAtMs: number;
  config?: Partial<RollbackDetectionConfig> | undefined;
}): VersionTransitionResult {
  const version: string = input.observedVersion.trim();
  const observedAtMs: number = input.observedAtMs;
  const config: RollbackDetectionConfig = resolveRollbackConfig(input.config);

  if (!input.state) {
    const baselineState: ActiveVersionState = {
      activeVersion: version,
      activeSinceMs: observedAtMs,
      activeLastSeenAtMs: observedAtMs,
      sequence: 1,
      recentVersions: [
        {
          version,
          firstSeenAtMs: observedAtMs,
          lastSeenAtMs: observedAtMs,
          firstSequence: 1,
        },
      ],
    };

    return {
      kind: VersionTransitionKind.Baseline,
      isRollback: false,
      shouldEmitEvent: false,
      version,
      previousVersion: null,
      nextState: baselineState,
      stateChanged: true,
    };
  }

  const { state } = input;
  const prunedResult: { entries: Array<RecentVersionEntry>; pruned: boolean } =
    pruneRecentVersions({
      entries: state.recentVersions,
      activeVersion: state.activeVersion,
      observedAtMs,
      retentionMs: config.versionRetentionMs,
      maxEntries: config.maxRecentVersions,
    });
  const recentVersions: Array<RecentVersionEntry> = prunedResult.entries;

  // Ensure activeVersion always has an entry in recentVersions.
  let activeEntry: RecentVersionEntry | undefined = recentVersions.find(
    (entry: RecentVersionEntry): boolean => {
      return entry.version === state.activeVersion;
    },
  );

  if (!activeEntry) {
    activeEntry = {
      version: state.activeVersion,
      firstSeenAtMs: state.activeSinceMs,
      lastSeenAtMs: state.activeLastSeenAtMs,
      firstSequence: state.sequence,
    };
    recentVersions.push(activeEntry);
  }

  // Steady state: observing the currently active version.
  if (version === state.activeVersion) {
    const nextActiveLastSeenAtMs: number = Math.max(
      state.activeLastSeenAtMs,
      observedAtMs,
    );
    activeEntry.lastSeenAtMs = Math.max(
      activeEntry.lastSeenAtMs,
      nextActiveLastSeenAtMs,
    );

    const stateChanged: boolean =
      Boolean(state.candidate) ||
      nextActiveLastSeenAtMs > state.activeLastSeenAtMs ||
      prunedResult.pruned;

    const nextState: ActiveVersionState = {
      activeVersion: state.activeVersion,
      activeSinceMs: state.activeSinceMs,
      activeLastSeenAtMs: nextActiveLastSeenAtMs,
      sequence: state.sequence,
      recentVersions,
    };

    return {
      kind: VersionTransitionKind.None,
      isRollback: false,
      shouldEmitEvent: false,
      version,
      previousVersion: null,
      nextState,
      stateChanged,
    };
  }

  const existingEntry: RecentVersionEntry | undefined = recentVersions.find(
    (entry: RecentVersionEntry): boolean => {
      return entry.version === version;
    },
  );

  // Brand-new (or expired past retention) version -> immediate forward deploy.
  if (!existingEntry) {
    const nextSequence: number = state.sequence + 1;
    const withNewEntry: Array<RecentVersionEntry> = pruneRecentVersions({
      entries: [
        ...recentVersions,
        {
          version,
          firstSeenAtMs: observedAtMs,
          lastSeenAtMs: observedAtMs,
          firstSequence: nextSequence,
        },
      ],
      activeVersion: version,
      observedAtMs,
      retentionMs: config.versionRetentionMs,
      maxEntries: config.maxRecentVersions,
    }).entries;

    const nextState: ActiveVersionState = {
      activeVersion: version,
      activeSinceMs: observedAtMs,
      activeLastSeenAtMs: observedAtMs,
      sequence: nextSequence,
      recentVersions: withNewEntry,
    };

    return {
      kind: VersionTransitionKind.Deploy,
      isRollback: false,
      shouldEmitEvent: true,
      version,
      previousVersion: state.activeVersion,
      nextState,
      stateChanged: true,
    };
  }

  /*
   * Previously-seen non-active version reappeared. Keep its lastSeenAtMs fresh
   * so long-lived canary/side-by-side versions do not expire and re-fire as
   * brand-new deploys.
   */
  const prevLastSeenAtMs: number = existingEntry.lastSeenAtMs;
  existingEntry.lastSeenAtMs = Math.max(
    existingEntry.lastSeenAtMs,
    observedAtMs,
  );

  const silenceElapsedMs: number = observedAtMs - state.activeLastSeenAtMs;

  /*
   * Active version is still reporting within the silence window: this is a
   * rolling-deploy draining pod or concurrent blue/green / canary traffic.
   * Suppress without accumulating rollback confirmation counts.
   */
  if (silenceElapsedMs < config.activeSilenceWindowMs) {
    const stateChanged: boolean =
      Boolean(state.candidate) ||
      existingEntry.lastSeenAtMs > prevLastSeenAtMs ||
      prunedResult.pruned;

    return {
      kind: VersionTransitionKind.None,
      isRollback: false,
      shouldEmitEvent: false,
      version,
      previousVersion: null,
      nextState: {
        activeVersion: state.activeVersion,
        activeSinceMs: state.activeSinceMs,
        activeLastSeenAtMs: state.activeLastSeenAtMs,
        sequence: state.sequence,
        recentVersions,
      },
      stateChanged,
    };
  }

  /*
   * Active version has been silent for at least activeSilenceWindowMs. Track
   * consecutive sightings of the returning version to confirm dominance.
   */
  const nextCandidate: ActiveVersionCandidate =
    state.candidate && state.candidate.version === version
      ? {
          version,
          firstObservedAtMs: Math.min(
            state.candidate.firstObservedAtMs,
            observedAtMs,
          ),
          lastObservedAtMs: Math.max(
            state.candidate.lastObservedAtMs,
            observedAtMs,
          ),
          observationCount: state.candidate.observationCount + 1,
        }
      : {
          version,
          firstObservedAtMs: observedAtMs,
          lastObservedAtMs: observedAtMs,
          observationCount: 1,
        };

  const confirmationSpanMs: number =
    nextCandidate.lastObservedAtMs - nextCandidate.firstObservedAtMs;
  const isConfirmed: boolean =
    nextCandidate.observationCount >= config.minConsecutiveObservations &&
    confirmationSpanMs >= config.minConfirmationWindowMs;

  if (!isConfirmed) {
    return {
      kind: VersionTransitionKind.PendingRollback,
      isRollback: false,
      shouldEmitEvent: false,
      version,
      previousVersion: null,
      nextState: {
        activeVersion: state.activeVersion,
        activeSinceMs: state.activeSinceMs,
        activeLastSeenAtMs: state.activeLastSeenAtMs,
        sequence: state.sequence,
        recentVersions,
        candidate: nextCandidate,
      },
      stateChanged: true,
    };
  }

  /*
   * Confirmed transition to a previously-seen version. Returning to an earlier
   * version (lower firstSequence) is a rollback; returning to a newer version
   * after an earlier rollback is a roll-forward deployment.
   */
  const isRollback: boolean =
    existingEntry.firstSequence < activeEntry.firstSequence;
  const nextSequence: number = state.sequence + 1;

  return {
    kind: isRollback
      ? VersionTransitionKind.Rollback
      : VersionTransitionKind.Deploy,
    isRollback,
    shouldEmitEvent: true,
    version,
    previousVersion: state.activeVersion,
    nextState: {
      activeVersion: version,
      activeSinceMs: observedAtMs,
      activeLastSeenAtMs: observedAtMs,
      sequence: nextSequence,
      recentVersions,
    },
    stateChanged: true,
  };
}

/*
 * Parse comma- or whitespace-separated positive PR numbers from a ChangeEvent
 * attribute (e.g. "42" or "42, 43, #44"). Deduplicated and bounded.
 */
export function parsePullRequestNumbersFromAttribute(
  value: string | undefined,
  maxNumbers: number = 50,
): Array<number> {
  if (!value || typeof value !== "string") {
    return [];
  }

  const numbers: Set<number> = new Set<number>();
  const matches: RegExpMatchArray | null = value.match(/\d+/g);

  if (!matches) {
    return [];
  }

  for (const match of matches) {
    const parsed: number = Number(match);

    if (Number.isSafeInteger(parsed) && parsed > 0) {
      numbers.add(parsed);

      if (numbers.size >= maxNumbers) {
        break;
      }
    }
  }

  return Array.from(numbers);
}
