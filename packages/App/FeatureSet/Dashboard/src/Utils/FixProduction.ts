import FixProductionCheck from "Common/Types/AI/FixProductionCheck";
import FixProductionStatus from "Common/Types/AI/FixProductionStatus";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  AITaskTone,
  FIX_PRODUCTION_LABELS,
  getFixProductionTone,
} from "./ExceptionAIAssistance";

/*
 * What production showed about a merged AI fix (FixProductionVerifier on
 * the server), in words, by what the fix was watched for
 * (FixProductionCheck). Waiting for the deploy and watching read the same
 * for every fix; what a verdict means does not: an exception that stopped,
 * an operation made faster, a monitor that stopped raising incidents,
 * telemetry that arrives. Pure, so every word is pinned by tests; each
 * label is English, wrapped in translationKey() so the extractor finds it,
 * and translated where it is drawn.
 */

const WAITING: Pick<
  Record<FixProductionStatus, string>,
  | FixProductionStatus.AwaitingDeploy
  | FixProductionStatus.Watching
  | FixProductionStatus.Unverifiable
> = {
  [FixProductionStatus.AwaitingDeploy]:
    FIX_PRODUCTION_LABELS[FixProductionStatus.AwaitingDeploy],
  [FixProductionStatus.Watching]:
    FIX_PRODUCTION_LABELS[FixProductionStatus.Watching],
  [FixProductionStatus.Unverifiable]:
    FIX_PRODUCTION_LABELS[FixProductionStatus.Unverifiable],
};

export const FIX_PRODUCTION_CHECK_LABELS: Record<
  FixProductionCheck,
  Record<FixProductionStatus, string>
> = {
  [FixProductionCheck.Exception]: FIX_PRODUCTION_LABELS,
  [FixProductionCheck.Performance]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Faster in production"),
    [FixProductionStatus.Regressed]: translationKey("Still slow after the fix"),
  },
  [FixProductionCheck.Recurrence]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Fixed in production"),
    [FixProductionStatus.Regressed]: translationKey(
      "Happened again after the fix",
    ),
  },
  [FixProductionCheck.Telemetry]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Arriving in production"),
    [FixProductionStatus.Regressed]: translationKey(
      "Telemetry stopped after the fix",
    ),
  },
  /*
   * A code fix of a Data Security telemetry leak (#10368): the service's
   * new version writes no more of the data, or still does.
   */
  [FixProductionCheck.TelemetryLeak]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey(
      "Leak stopped in production",
    ),
    [FixProductionStatus.Regressed]: translationKey(
      "Still written after the fix",
    ),
  },
  /*
   * A fix in the infrastructure code that declares a store (#10368): it
   * waits to be applied, not deployed, and its proof is the store's check
   * passing when its configuration is read again.
   */
  [FixProductionCheck.StoreConfiguration]: {
    [FixProductionStatus.AwaitingDeploy]: translationKey(
      "Merged, not applied yet",
    ),
    [FixProductionStatus.Watching]: translationKey("Applied to some stores"),
    [FixProductionStatus.Verified]: translationKey("Applied: the check passes"),
    [FixProductionStatus.Regressed]: translationKey(
      "The check failed again after the fix",
    ),
    [FixProductionStatus.Unverifiable]: translationKey(
      "Not verified as applied",
    ),
  },
  // Slow code found in a service's profiles (#13177).
  [FixProductionCheck.Profile]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Faster in production"),
    [FixProductionStatus.Regressed]: translationKey("Still slow after the fix"),
  },
  // Log issues: error log patterns, noisy logs, missing logging (#13177).
  [FixProductionCheck.LogPattern]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Fixed in production"),
    [FixProductionStatus.Regressed]: translationKey(
      "Still happening after the fix",
    ),
  },
  // Metric health: cardinality, histogram buckets, missing metrics, drift (#13177).
  [FixProductionCheck.MetricHealth]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Improved in production"),
    [FixProductionStatus.Regressed]: translationKey(
      "No improvement after the fix",
    ),
  },
  // Frontend RUM UX regressions: frustration, Web Vitals, funnels (#13208).
  [FixProductionCheck.RumUx]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey("Improved in production"),
    [FixProductionStatus.Regressed]: translationKey(
      "No improvement after the fix",
    ),
  },
  // FinOps-to-Code right-sizing verification (#13211).
  [FixProductionCheck.CostOptimization]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey(
      "Savings verified in production",
    ),
    [FixProductionStatus.Regressed]: translationKey(
      "Cost or reliability regressed",
    ),
  },
  // Self-improving AI app golden-eval & prompt/tool/routing verification (#13210).
  [FixProductionCheck.LlmQuality]: {
    ...WAITING,
    [FixProductionStatus.Verified]: translationKey(
      "AI quality improved in production",
    ),
    [FixProductionStatus.Regressed]: translationKey(
      "AI quality or latency regressed",
    ),
  },
};

// The fields of a verdict its words are chosen by.
export interface FixProductionWords {
  status: FixProductionStatus;
  // Absent: an exception fix, the only kind watched before the checks.
  check?: FixProductionCheck | undefined;
}

export function getFixProductionLabel(production: FixProductionWords): string {
  return FIX_PRODUCTION_CHECK_LABELS[
    production.check || FixProductionCheck.Exception
  ][production.status];
}

export function getFixProductionVerdictTone(
  production: FixProductionWords,
): AITaskTone {
  return getFixProductionTone(production.status);
}

export interface RegressedFixActionsState {
  showActions: boolean;
  showRevertAction: boolean;
  showRound2Action: boolean;
}

/*
 * Whether a FixProductionVerdict card should display regressed-fix actions
 * (Open Revert PR / Try Round-2 Fix): only on full (non-compact) cards for
 * regressed AI fix PRs that carry their pullRequestId.
 */
export function getRegressedFixActionsState(data: {
  status: FixProductionStatus;
  pullRequestId?: string | undefined;
  canRevert?: boolean | undefined;
  revertPullRequestUrl?: string | undefined;
  revertAiRunId?: string | undefined;
  isCompact?: boolean | undefined;
}): RegressedFixActionsState {
  if (
    data.isCompact ||
    data.status !== FixProductionStatus.Regressed ||
    !data.pullRequestId
  ) {
    return {
      showActions: false,
      showRevertAction: false,
      showRound2Action: false,
    };
  }

  const showRevertAction: boolean = Boolean(
    data.revertPullRequestUrl || data.revertAiRunId || data.canRevert !== false,
  );

  return {
    showActions: true,
    showRevertAction,
    showRound2Action: true,
  };
}
