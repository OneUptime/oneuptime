import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  ReactNode,
} from "react";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { getSentenceSeparator } from "Common/UI/Utils/SentenceSeparator";
import { Translator, formatList } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  EmptyPromQLQuery,
  EmptyPromQLReason,
  EmptyPromQLReasonKind,
} from "../../../Utils/EmptyPromQLQuery";
import { replaceMetricInQuery } from "../../Dashboard/Utils/PromQLQueryHelper";
import {
  EmptyPromQLReasonSentence,
  SUGGESTED_METRICS_SLOT,
  getEmptyPromQLReasonSentences,
} from "./EmptyPromQLReasonCopy";
import useEmptyPromQLReasons from "./UseEmptyPromQLReasons";

export const EMPTY_PROMQL_REASONS_TEST_ID: string = "empty-promql-reasons";
export const SUGGESTED_METRIC_TEST_ID: string = "empty-promql-suggested-metric";

export interface ComponentProps {
  // The query that came back empty; null for one that did not.
  query: EmptyPromQLQuery | null;
  // The query as it is being written, its variables not filled in.
  writtenQuery: string;
  // A name that was suggested was picked: the written query with it.
  onQueryCorrected: (query: string) => void;
  // In a form of small text, such as a widget's settings.
  isSmall?: boolean | undefined;
}

/*
 * Why a query came back empty, where it is written (issue #22007): every
 * reason there is, each on lines of its own. A metric it suggests is a button
 * that puts the name into the query, in the place of the one that is not there.
 */
const EmptyPromQLReasons: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const reasons: Array<EmptyPromQLReason> = useEmptyPromQLReasons(props.query);

  if (reasons.length === 0) {
    return <></>;
  }

  // What a query is written with, which reads left to right in any sentence.
  const renderCode: (code: ReadonlyArray<string>) => ReactElement = (
    code: ReadonlyArray<string>,
  ): ReactElement => {
    return (
      <span dir="ltr" className="font-mono text-gray-900">
        {formatList(code, translator)}
      </span>
    );
  };

  const renderSuggestions: (
    names: ReadonlyArray<string>,
    metric: string,
  ) => ReactElement = (
    names: ReadonlyArray<string>,
    metric: string,
  ): ReactElement => {
    const correctWith: (name: string) => string = (name: string): string => {
      return replaceMetricInQuery({
        query: props.writtenQuery,
        metric,
        replacement: name,
      });
    };

    // Where a variable names the metric, the query has no name to change.
    if (
      names.every((name: string): boolean => {
        return correctWith(name) === props.writtenQuery;
      })
    ) {
      return renderCode(names);
    }

    // Words of the sentence: what ends it stands beside the last of them.
    return (
      <>
        {names.map((name: string, index: number): ReactElement => {
          return (
            <Fragment key={name}>
              {index > 0 ? " " : ""}
              <button
                type="button"
                dir="ltr"
                data-testid={SUGGESTED_METRIC_TEST_ID}
                className="my-0.5 max-w-full rounded-md border border-gray-300 bg-white px-2 py-0.5 text-start align-middle font-mono text-xs text-gray-700 transition-colors [overflow-wrap:anywhere] hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11"
                onClick={() => {
                  props.onQueryCorrected(correctWith(name));
                }}
              >
                {name}
              </button>
            </Fragment>
          );
        })}
      </>
    );
  };

  const renderSentence: (
    sentence: EmptyPromQLReasonSentence,
    reason: EmptyPromQLReason,
  ) => ReactElement = (
    sentence: EmptyPromQLReasonSentence,
    reason: EmptyPromQLReason,
  ): ReactElement => {
    const slots: Record<string, ReactNode> = {};

    for (const [slot, code] of Object.entries(sentence.code)) {
      slots[slot] =
        slot === SUGGESTED_METRICS_SLOT &&
        reason.kind === EmptyPromQLReasonKind.UnknownMetric
          ? renderSuggestions(code, reason.metric)
          : renderCode(code);
    }

    return (
      <TranslatedSentence
        template={sentence.template}
        count={sentence.count}
        slots={slots}
      />
    );
  };

  // The space after a sentence, which Chinese and Japanese do not write.
  const getSpaceAfter: (
    sentence: EmptyPromQLReasonSentence | undefined,
  ) => string = (sentence: EmptyPromQLReasonSentence | undefined): string => {
    return typeof sentence?.template === "string"
      ? getSentenceSeparator(translator.translateText(sentence.template) || "")
      : "";
  };

  return (
    <div
      className={`flex items-start gap-2 rounded-md border border-gray-200 bg-gray-50 px-3 py-2 text-gray-700 ${
        props.isSmall ? "text-xs leading-5" : "text-sm leading-6"
      }`}
      role="status"
      data-testid={EMPTY_PROMQL_REASONS_TEST_ID}
    >
      <Icon
        icon={IconProp.Info}
        className={`h-4 w-4 shrink-0 text-gray-400 ${
          props.isSmall ? "mt-0.5" : "mt-1"
        }`}
      />
      <div className="min-w-0 flex-1 space-y-1 [overflow-wrap:anywhere]">
        {reasons.map(
          (reason: EmptyPromQLReason, reasonIndex: number): ReactElement => {
            return (
              <p key={reasonIndex}>
                {getEmptyPromQLReasonSentences({
                  reason,
                  isInstant: Boolean(props.query?.isInstant),
                }).map(
                  (
                    sentence: EmptyPromQLReasonSentence,
                    index: number,
                    sentences: Array<EmptyPromQLReasonSentence>,
                  ): ReactElement => {
                    return (
                      <Fragment key={index}>
                        {getSpaceAfter(sentences[index - 1])}
                        {renderSentence(sentence, reason)}
                      </Fragment>
                    );
                  },
                )}
              </p>
            );
          },
        )}
      </div>
    </div>
  );
};

export default EmptyPromQLReasons;
