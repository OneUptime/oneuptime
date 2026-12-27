import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import ErrorClass from "Common/Types/Telemetry/ErrorClass";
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
  // Whether the insight's page offers to have it ask for attention again.
  isReopenOffered?: boolean | undefined;
}

const CAN_WAIT: InsightNotedReason = {
  label: translationKey("Can wait"),
  sentence: translationKey(
    "OneUptime noted this and does not ask for your attention: it can wait.",
  ),
};

const EXPECTED: InsightNotedReason = {
  label: translationKey("Expected"),
  sentence: translationKey(
    "OneUptime AI found this to be expected, so it does not ask for your attention. Reopen it if it should.",
  ),
  isReopenOffered: true,
};

const SHORT_LIVED: InsightNotedReason = {
  label: translationKey("Short-lived so far"),
  sentence: translationKey(
    "OneUptime noted this and does not ask for your attention yet. It does once this has lasted for more than an hour.",
  ),
};

// What a triage calls an error that is meant to happen.
const EXPECTED_CLASSIFICATIONS: ReadonlyArray<string | undefined> = [
  ErrorClass.ExpectedDenial,
  ErrorClass.UserError,
];

export function getInsightNotedReason(insight: AIInsight): InsightNotedReason {
  if (insight.severity === AIInsightSeverity.Low) {
    return CAN_WAIT;
  }

  // A severe one, and one that a person answered, ask all the same.
  if (
    insight.severity !== AIInsightSeverity.High &&
    !insight.humanVerdictAt &&
    EXPECTED_CLASSIFICATIONS.includes(insight.classification)
  ) {
    return EXPECTED;
  }

  return SHORT_LIVED;
}
