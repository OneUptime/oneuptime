import { describe, expect, test } from "@jest/globals";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import {
  getInsightNotedReason,
  InsightNotedReason,
} from "../../FeatureSet/Dashboard/src/Components/AIInsights/InsightNotedReason";

/*
 * Why an insight is only noted, as the pages say it: by the same lines as
 * the server decides it (is_only_noted in ou-ai's insight_scan/attention.rs).
 */

function reasonOf(
  severity: AIInsightSeverity,
  classification?: string,
  isAnswered: boolean = false,
): InsightNotedReason {
  const insight: AIInsight = new AIInsight();
  insight.severity = severity;
  if (classification) {
    insight.classification = classification;
  }
  if (isAnswered) {
    insight.humanVerdictAt = new Date("2026-10-08T12:00:00.000Z");
  }
  return getInsightNotedReason(insight);
}

describe("why an insight is only noted", () => {
  test.each([
    [AIInsightSeverity.Low, undefined, false, "Can wait"],
    [AIInsightSeverity.Low, "code-fault", false, "Can wait"],
    [AIInsightSeverity.Low, "user-error", false, "Can wait"],
    [AIInsightSeverity.Medium, undefined, false, "Short-lived so far"],
    [AIInsightSeverity.Medium, "code-fault", false, "Short-lived so far"],
    [AIInsightSeverity.Medium, "infrastructure", false, "Short-lived so far"],
    [AIInsightSeverity.Medium, "unknown", false, "Short-lived so far"],
    [AIInsightSeverity.Medium, "expected-denial", false, "Expected"],
    [AIInsightSeverity.Medium, "user-error", false, "Expected"],
    [AIInsightSeverity.Medium, "expected-denial", true, "Short-lived so far"],
    [AIInsightSeverity.Medium, "user-error", true, "Short-lived so far"],
    [AIInsightSeverity.High, undefined, false, "Short-lived so far"],
    [AIInsightSeverity.High, "expected-denial", false, "Short-lived so far"],
    [AIInsightSeverity.High, "user-error", false, "Short-lived so far"],
  ] as Array<[AIInsightSeverity, string | undefined, boolean, string]>)(
    "%s, found to be %s, answered by a person: %s - %s",
    (
      severity: AIInsightSeverity,
      classification: string | undefined,
      isAnswered: boolean,
      label: string,
    ) => {
      const reason: InsightNotedReason = reasonOf(
        severity,
        classification,
        isAnswered,
      );

      expect(reason.label).toBe(label);
      // What asked once and was set aside can be brought back.
      expect(Boolean(reason.isReopenOffered)).toBe(label === "Expected");
    },
  );
});
