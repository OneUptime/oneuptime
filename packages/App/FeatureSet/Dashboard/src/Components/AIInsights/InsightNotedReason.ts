import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * Why an insight is only noted and does not ask for attention. The server
 * decides it, by what the insight says of itself (ou-ai's
 * insight_scan/attention.rs): this says the same in the reader's words.
 * English, translated when drawn.
 */
export interface InsightNotedReason {
  // Beside "Noted", in the list and on the insight's page.
  label: string;
  // On the insight's page.
  sentence: string;
}

const CAN_WAIT: InsightNotedReason = {
  label: translationKey("Can wait"),
  sentence: translationKey(
    "OneUptime noted this and does not ask for your attention: it can wait.",
  ),
};

const SHORT_LIVED: InsightNotedReason = {
  label: translationKey("Short-lived so far"),
  sentence: translationKey(
    "OneUptime noted this and does not ask for your attention yet. It does once this has lasted for more than an hour.",
  ),
};

export function getInsightNotedReason(insight: AIInsight): InsightNotedReason {
  return insight.severity === AIInsightSeverity.Low ? CAN_WAIT : SHORT_LIVED;
}
