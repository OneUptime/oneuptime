import { formatNameList } from "Common/UI/Utils/NameList";
import { joinSentences } from "Common/UI/Utils/SentenceSeparator";
import {
  PluralTemplate,
  SentenceOptions,
  TemplateValues,
  Translator,
  composedValue,
  formatList,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import {
  EmptyPromQLReason,
  EmptyPromQLReasonKind,
} from "../../../Utils/EmptyPromQLQuery";

/*
 * What a query's empty answer is explained with (issue #22007): one or two
 * short sentences a reason, which name what to change in the query as it is
 * written there - a metric, a label, a matcher, a range.
 *
 * Kept free of React: a widget says them as one line of text, and the
 * editors draw them with the names set apart and those to pick from as
 * buttons (EmptyPromQLReasons).
 */
export interface EmptyPromQLReasonSentence {
  template: string | PluralTemplate;
  // Picks the form of a PluralTemplate.
  count?: number | undefined;
  /*
   * Its placeholders: what a query is written with, the same in every
   * language. More than one is a list.
   */
  code: Readonly<Record<string, ReadonlyArray<string>>>;
}

// The placeholder of the names to use instead of one that is not there.
export const SUGGESTED_METRICS_SLOT: string = "names";

const HAS_MORE_LABELS: PluralTemplate = {
  one: "It has {{labels}} and {{count}} other label.",
  other: "It has {{labels}} and {{count}} other labels.",
};

const getSentencesOfLabels: (
  reason: Extract<
    EmptyPromQLReason,
    { kind: EmptyPromQLReasonKind.MissingLabels }
  >,
) => Array<EmptyPromQLReasonSentence> = (
  reason: Extract<
    EmptyPromQLReason,
    { kind: EmptyPromQLReasonKind.MissingLabels }
  >,
): Array<EmptyPromQLReasonSentence> => {
  const sentences: Array<EmptyPromQLReasonSentence> = [
    reason.missing.length === 1
      ? {
          template: translationKey("{{metric}} has no label {{label}}."),
          code: { metric: [reason.metric], label: reason.missing },
        }
      : {
          template: translationKey(
            "{{metric}} does not have the labels {{labels}}.",
          ),
          code: { metric: [reason.metric], labels: reason.missing },
        },
  ];

  if (reason.labels.length === 0) {
    sentences.push({
      template: translationKey("It has no labels at all."),
      code: {},
    });
  } else if (reason.moreLabels > 0) {
    sentences.push({
      template: HAS_MORE_LABELS,
      count: reason.moreLabels,
      code: { labels: reason.labels },
    });
  } else {
    sentences.push({
      template: translationKey("It has {{labels}}."),
      code: { labels: reason.labels },
    });
  }

  return sentences;
};

export const getEmptyPromQLReasonSentences: (data: {
  reason: EmptyPromQLReason;
  // Worked out at the end of the time range alone: a table's query.
  isInstant: boolean;
}) => Array<EmptyPromQLReasonSentence> = (data: {
  reason: EmptyPromQLReason;
  isInstant: boolean;
}): Array<EmptyPromQLReasonSentence> => {
  const { reason, isInstant } = data;

  switch (reason.kind) {
    case EmptyPromQLReasonKind.UnknownMetric:
      return [
        {
          template: translationKey("There is no metric called {{metric}}."),
          code: { metric: [reason.metric] },
        },
        ...(reason.suggestions.length > 0
          ? [
              {
                template: translationKey("Did you mean {{names}}?"),
                code: { [SUGGESTED_METRICS_SLOT]: reason.suggestions },
              },
            ]
          : []),
      ];

    case EmptyPromQLReasonKind.NoData:
      if (reason.earlierBy) {
        return [
          {
            template: translationKey(
              "{{metric}} has no data {{duration}} before this time range.",
            ),
            code: { metric: [reason.metric], duration: [reason.earlierBy] },
          },
        ];
      }

      return [
        {
          template: isInstant
            ? translationKey(
                "{{metric}} exists, but has no data at the end of this time range.",
              )
            : translationKey(
                "{{metric}} exists, but has no data in this time range.",
              ),
          code: { metric: [reason.metric] },
        },
      ];

    case EmptyPromQLReasonKind.MissingLabels:
      return getSentencesOfLabels(reason);

    case EmptyPromQLReasonKind.NoMatch:
      return [
        {
          template: isInstant
            ? translationKey(
                "{{metric}} has data at the end of this time range, but none with {{matchers}}.",
              )
            : translationKey(
                "{{metric}} has data in this time range, but none with {{matchers}}.",
              ),
          code: { metric: [reason.metric], matchers: reason.matchers },
        },
      ];

    case EmptyPromQLReasonKind.NoBucketLabel:
      return [
        {
          template: translationKey(
            "{{function}} needs the label {{label}}, and this query leaves it out.",
          ),
          code: { function: ["histogram_quantile()"], label: ["le"] },
        },
        {
          template: translationKey("Group by it too, as in {{example}}."),
          code: { example: ["sum by (le) (...)"] },
        },
      ];

    case EmptyPromQLReasonKind.ShortRange:
      return [
        {
          template: translationKey(
            "{{function}} needs at least two data points in its range, and {{metric}} has fewer in {{range}}.",
          ),
          code: {
            function: [`${reason.functionName}()`],
            metric: [reason.metric],
            range: [`[${reason.range}]`],
          },
        },
        ...(reason.enough
          ? [
              {
                template: translationKey("Try {{range}}."),
                code: { range: [`[${reason.enough}]`] },
              },
            ]
          : []),
      ];

    case EmptyPromQLReasonKind.NothingMatched:
      return [
        {
          template: isInstant
            ? translationKey(
                "The metrics and labels in this query exist, but it has no result at the end of this time range.",
              )
            : translationKey(
                "The metrics and labels in this query exist, but it has no result in this time range.",
              ),
          code: {},
        },
      ];
  }
};

// A reason as one line of text in the reader's language, to be drawn.
export const writeEmptyPromQLReason: (data: {
  reason: EmptyPromQLReason;
  isInstant: boolean;
  translator: Translator;
}) => string = (data: {
  reason: EmptyPromQLReason;
  isInstant: boolean;
  translator: Translator;
}): string => {
  const options: SentenceOptions = { setsValuesApart: true };

  return joinSentences(
    getEmptyPromQLReasonSentences(data).map(
      (sentence: EmptyPromQLReasonSentence): string => {
        const values: TemplateValues = {};

        for (const [slot, code] of Object.entries(sentence.code)) {
          values[slot] = composedValue((translator: Translator): string => {
            return slot === SUGGESTED_METRICS_SLOT
              ? formatNameList(code, "or", translator)
              : formatList(code, translator);
          });
        }

        return typeof sentence.template === "string"
          ? data.translator.translateTemplate(
              sentence.template,
              values,
              options,
            )
          : data.translator.translatePlural(
              sentence.template,
              sentence.count ?? 0,
              values,
              options,
            );
      },
    ),
  );
};
