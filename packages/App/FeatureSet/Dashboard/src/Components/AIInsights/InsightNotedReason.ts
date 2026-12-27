import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import ErrorClass from "Common/Types/Telemetry/ErrorClass";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * Why an insight stands where no person put it. The server decides it, by
 * what the insight says of itself (ou-ai's insight_scan/attention.rs): this
 * says the same in the reader's words. English, translated when drawn.
 */
export interface InsightReason {
  // On the insight's page.
  sentence: string;
  // The id of the insight that the sentence names, as {{insight}}.
  relatedTo?: string | undefined;
  // The day that the sentence names, as {{date}}.
  date?: Date | undefined;
}

// Why an insight is only noted and does not ask for attention.
export interface InsightNotedReason extends InsightReason {
  // Beside "Noted", in the list and on the insight's page.
  label: string;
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

const RELATED: InsightNotedReason = {
  label: translationKey("Same cause as another"),
  sentence: translationKey(
    "OneUptime noted this and does not ask for your attention: it most likely has the same cause as {{insight}}. Reopen it if it is a problem of its own.",
  ),
  isReopenOffered: true,
};

const SHORT_LIVED: InsightNotedReason = {
  label: translationKey("Short-lived so far"),
  sentence: translationKey(
    "OneUptime noted this and does not ask for your attention yet. It does once this has lasted for more than an hour.",
  ),
};

const CLOSED_TOGETHER: InsightReason = {
  sentence: translationKey(
    "OneUptime closed this together with {{insight}}, which most likely has the same cause.",
  ),
};

const NOT_FOUND: InsightReason = {
  sentence: translationKey(
    "OneUptime closed this because it had not been found since {{date}}.",
  ),
};

const EXCEPTION_CLOSED: InsightReason = {
  sentence: translationKey(
    "OneUptime closed this because its exception was resolved or archived.",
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

  const relatedTo: string | undefined = insight.evidence?.relatedTo;

  return relatedTo ? { ...RELATED, relatedTo } : SHORT_LIVED;
}

// Why OneUptime closed an insight that no person closed, where it is known.
export function getInsightClosedReason(
  insight: AIInsight,
): InsightReason | undefined {
  switch (insight.evidence?.closedBecause) {
    case "NotFound":
      return { ...NOT_FOUND, date: insight.lastSeenAt };
    case "ExceptionClosed":
      return EXCEPTION_CLOSED;
    default: {
      const relatedTo: string | undefined = insight.evidence?.relatedTo;

      return relatedTo ? { ...CLOSED_TOGETHER, relatedTo } : undefined;
    }
  }
}
