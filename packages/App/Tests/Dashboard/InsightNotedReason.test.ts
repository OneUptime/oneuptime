import { describe, expect, test } from "@jest/globals";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import {
  getInsightClosedReason,
  getInsightNotedReason,
  InsightNotedReason,
} from "../../FeatureSet/Dashboard/src/Components/AIInsights/InsightNotedReason";

/*
 * Why an insight is only noted, as the pages say it: by the same lines as
 * the server decides it (is_only_noted in ou-ai's insight_scan/attention.rs).
 */

const FIRST: string = "11111111-1111-4111-8111-111111111111";

function reasonOf(
  severity: AIInsightSeverity,
  classification?: string,
  isAnswered: boolean = false,
  relatedTo?: string,
): InsightNotedReason {
  const insight: AIInsight = new AIInsight();
  insight.severity = severity;
  insight.evidence = relatedTo ? { relatedTo: relatedTo } : {};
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
      expect(reason.relatedTo).toBeUndefined();
      // What asked once and was set aside can be brought back.
      expect(Boolean(reason.isReopenOffered)).toBe(label === "Expected");

      // One that waits behind another says so, unless it is noted anyway.
      const behind: InsightNotedReason = reasonOf(
        severity,
        classification,
        isAnswered,
        FIRST,
      );
      const isNotedAnyway: boolean = label !== "Short-lived so far";

      expect(behind.label).toBe(
        isNotedAnyway ? label : "Same cause as another",
      );
      expect(behind.relatedTo).toBe(isNotedAnyway ? undefined : FIRST);
      expect(behind.sentence.includes("{{insight}}")).toBe(!isNotedAnyway);
      expect(Boolean(behind.isReopenOffered)).toBe(label !== "Can wait");
    },
  );
});

describe("why OneUptime closed an insight that no person closed", () => {
  test("it was closed with the one it waited behind", () => {
    const insight: AIInsight = new AIInsight();
    expect(getInsightClosedReason(insight)).toBeUndefined();

    insight.evidence = { log: {} as never };
    expect(getInsightClosedReason(insight)).toBeUndefined();

    insight.evidence = { relatedTo: FIRST };
    expect(getInsightClosedReason(insight)).toEqual({
      sentence:
        "OneUptime closed this together with {{insight}}, which most likely has the same cause.",
      relatedTo: FIRST,
    });
  });

  test("it was not found for a while, or its exception was closed", () => {
    const insight: AIInsight = new AIInsight();
    insight.lastSeenAt = new Date("2026-03-12T10:00:00Z");
    // What it waited behind does not matter then.
    insight.evidence = { closedBecause: "NotFound", relatedTo: FIRST };
    expect(getInsightClosedReason(insight)).toEqual({
      sentence:
        "OneUptime closed this because it had not been found since {{date}}.",
      date: insight.lastSeenAt,
    });

    insight.evidence = { closedBecause: "ExceptionClosed", relatedTo: FIRST };
    expect(getInsightClosedReason(insight)).toEqual({
      sentence:
        "OneUptime closed this because its exception was resolved or archived.",
    });
  });
});
