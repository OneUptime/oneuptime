import { describe, expect, test } from "@jest/globals";
import FixProductionCheck from "Common/Types/AI/FixProductionCheck";
import FixProductionStatus from "Common/Types/AI/FixProductionStatus";
import {
  FIX_PRODUCTION_LABELS,
  getFixProductionTone,
} from "../../FeatureSet/Dashboard/src/Utils/ExceptionAIAssistance";
import {
  FIX_PRODUCTION_CHECK_LABELS,
  getFixProductionLabel,
  getFixProductionVerdictTone,
  getRegressedFixActionsState,
} from "../../FeatureSet/Dashboard/src/Utils/FixProduction";

/*
 * The words for what production showed about a merged AI fix. Waiting for
 * the deploy and watching read alike for every fix that is deployed, and a
 * fix in the code that declares a store waits to be applied instead; a
 * verdict says what it means for that kind of fix - an exception stopped,
 * an operation made faster, a monitor quiet, telemetry arriving, a leak
 * stopped, a store's check passing - and its tone says at a glance whether
 * it worked.
 */

describe("FIX_PRODUCTION_CHECK_LABELS", () => {
  test("every check words every status", () => {
    for (const check of Object.values(FixProductionCheck)) {
      expect(Object.keys(FIX_PRODUCTION_CHECK_LABELS[check]).sort()).toEqual(
        Object.values(FixProductionStatus).sort(),
      );

      for (const status of Object.values(FixProductionStatus)) {
        expect(FIX_PRODUCTION_CHECK_LABELS[check][status].trim()).not.toBe("");
      }
    }
  });

  test("waiting, watching and not knowing read alike for every kind of fix that waits for a deploy", () => {
    for (const check of Object.values(FixProductionCheck)) {
      // Applied, not deployed: its own words, below.
      if (check === FixProductionCheck.StoreConfiguration) {
        continue;
      }

      for (const status of [
        FixProductionStatus.AwaitingDeploy,
        FixProductionStatus.Watching,
        FixProductionStatus.Unverifiable,
      ]) {
        expect(FIX_PRODUCTION_CHECK_LABELS[check][status]).toBe(
          FIX_PRODUCTION_LABELS[status],
        );
      }
    }
  });

  test("a fix in the code that declares a store waits to be applied, not deployed (#10368)", () => {
    expect(
      FIX_PRODUCTION_CHECK_LABELS[FixProductionCheck.StoreConfiguration],
    ).toEqual({
      [FixProductionStatus.AwaitingDeploy]: "Merged, not applied yet",
      [FixProductionStatus.Watching]: "Applied to some stores",
      [FixProductionStatus.Verified]: "Applied: the check passes",
      [FixProductionStatus.Regressed]: "The check failed again after the fix",
      [FixProductionStatus.Unverifiable]: "Not verified as applied",
    });

    // Never a deploy: no word of it says one.
    for (const label of Object.values(
      FIX_PRODUCTION_CHECK_LABELS[FixProductionCheck.StoreConfiguration],
    )) {
      expect(label).not.toMatch(/deploy/i);
    }
  });

  test("a verdict says what it means for the kind of fix", () => {
    expect(
      Object.values(FixProductionCheck).map((check: FixProductionCheck) => {
        return [
          check,
          FIX_PRODUCTION_CHECK_LABELS[check][FixProductionStatus.Verified],
          FIX_PRODUCTION_CHECK_LABELS[check][FixProductionStatus.Regressed],
        ];
      }),
    ).toEqual([
      [
        FixProductionCheck.Exception,
        "Fixed in production",
        "Still happening after the fix",
      ],
      [
        FixProductionCheck.Performance,
        "Faster in production",
        "Still slow after the fix",
      ],
      [
        FixProductionCheck.Recurrence,
        "Fixed in production",
        "Happened again after the fix",
      ],
      [
        FixProductionCheck.Telemetry,
        "Arriving in production",
        "Telemetry stopped after the fix",
      ],
      // A Data Security telemetry leak's code fix (#10368).
      [
        FixProductionCheck.TelemetryLeak,
        "Leak stopped in production",
        "Still written after the fix",
      ],
      // A store's configuration, fixed in the code that declares it (#10368).
      [
        FixProductionCheck.StoreConfiguration,
        "Applied: the check passes",
        "The check failed again after the fix",
      ],
      // Telemetry AI lanes (#13177).
      [
        FixProductionCheck.Profile,
        "Faster in production",
        "Still slow after the fix",
      ],
      [
        FixProductionCheck.LogPattern,
        "Fixed in production",
        "Still happening after the fix",
      ],
      [
        FixProductionCheck.MetricHealth,
        "Improved in production",
        "No improvement after the fix",
      ],
      // Frontend RUM UX regressions (#13208).
      [
        FixProductionCheck.RumUx,
        "Improved in production",
        "No improvement after the fix",
      ],
      // FinOps-to-Code right-sizing verification (#13211).
      [
        FixProductionCheck.CostOptimization,
        "Savings verified in production",
        "Cost or reliability regressed",
      ],
      // Self-improving AI app verification (#13210).
      [
        FixProductionCheck.LlmQuality,
        "AI quality improved in production",
        "AI quality or latency regressed",
      ],
    ]);
  });
});

describe("getFixProductionLabel", () => {
  test("a verdict without a check is an exception fix's, the only kind watched before", () => {
    expect(
      getFixProductionLabel({ status: FixProductionStatus.Regressed }),
    ).toBe("Still happening after the fix");
  });

  test("a check picks its words", () => {
    expect(
      getFixProductionLabel({
        status: FixProductionStatus.Verified,
        check: FixProductionCheck.Performance,
      }),
    ).toBe("Faster in production");
  });
});

describe("getFixProductionVerdictTone", () => {
  test("worked is green, did not is red, unknown is gray, on its way is blue - for every kind", () => {
    for (const check of Object.values(FixProductionCheck)) {
      for (const status of Object.values(FixProductionStatus)) {
        expect(getFixProductionVerdictTone({ status, check })).toBe(
          getFixProductionTone(status),
        );
      }
    }

    expect(getFixProductionTone(FixProductionStatus.Verified)).toBe("success");
    expect(getFixProductionTone(FixProductionStatus.Regressed)).toBe("danger");
    expect(getFixProductionTone(FixProductionStatus.Unverifiable)).toBe(
      "neutral",
    );
    expect(getFixProductionTone(FixProductionStatus.Watching)).toBe("info");
  });
});

describe("getRegressedFixActionsState", () => {
  const PR_ID: string = "33333333-3333-4333-8333-333333333333";

  test("hides actions on non-regressed verdicts, compact pills, or fixes without pullRequestId", () => {
    expect(
      getRegressedFixActionsState({
        status: FixProductionStatus.Verified,
        pullRequestId: PR_ID,
        canRevert: true,
      }),
    ).toEqual({
      showActions: false,
      showRevertAction: false,
      showRound2Action: false,
    });

    expect(
      getRegressedFixActionsState({
        status: FixProductionStatus.Regressed,
        pullRequestId: PR_ID,
        canRevert: true,
        isCompact: true,
      }),
    ).toEqual({
      showActions: false,
      showRevertAction: false,
      showRound2Action: false,
    });

    expect(
      getRegressedFixActionsState({
        status: FixProductionStatus.Regressed,
        canRevert: true,
      }),
    ).toEqual({
      showActions: false,
      showRevertAction: false,
      showRound2Action: false,
    });
  });

  test("shows both actions on full regressed cards when revert is available, and hides revert when unavailable", () => {
    expect(
      getRegressedFixActionsState({
        status: FixProductionStatus.Regressed,
        pullRequestId: PR_ID,
        canRevert: true,
      }),
    ).toEqual({
      showActions: true,
      showRevertAction: true,
      showRound2Action: true,
    });

    expect(
      getRegressedFixActionsState({
        status: FixProductionStatus.Regressed,
        pullRequestId: PR_ID,
        canRevert: false,
      }),
    ).toEqual({
      showActions: true,
      showRevertAction: false,
      showRound2Action: true,
    });

    // Already-opened revert PR or queued revert task still renders its link even if canRevert is omitted.
    expect(
      getRegressedFixActionsState({
        status: FixProductionStatus.Regressed,
        pullRequestId: PR_ID,
        canRevert: false,
        revertPullRequestUrl: "https://github.com/acme/app/pull/99",
      }),
    ).toEqual({
      showActions: true,
      showRevertAction: true,
      showRound2Action: true,
    });
  });
});
