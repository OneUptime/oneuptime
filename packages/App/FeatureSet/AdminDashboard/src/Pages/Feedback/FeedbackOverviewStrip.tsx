import {
  FeedbackOverviewMetrics,
  FeedbackQuickFilter,
  FeedbackTabName,
  formatFeedbackPercent,
} from "./FeedbackHelpers";
import EmptyFigure from "Common/UI/Components/EmptyFigure/EmptyFigure";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import StatTilesSkeleton from "Common/UI/Components/Skeleton/StatTilesSkeleton";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export interface FeedbackOverviewStripProps {
  metrics: FeedbackOverviewMetrics;
  sinceDays: number;
  isCloud: boolean;
  isLoading: boolean;
  isKeepingDocsFeedback: boolean;
  activeTab: FeedbackTabName;
  quickFilter: FeedbackQuickFilter;
  onSelectTotalAnswers: () => void;
  onSelectNeedsAttention: () => void;
  onSelectAskAi: () => void;
  onSelectDocs: () => void;
}

const FeedbackOverviewStrip: FunctionComponent<FeedbackOverviewStripProps> = (
  props: FeedbackOverviewStripProps,
): ReactElement => {
  const { i18n } = useTranslation();
  const translator: Translator = useTranslator();
  const language: string = i18n.resolvedLanguage || i18n.language || "en";

  const gridClassName: string = props.isCloud
    ? "grid grid-cols-1 gap-3 sm:grid-cols-3 sm:gap-4"
    : "grid grid-cols-2 gap-3 sm:gap-4 lg:grid-cols-4";

  if (props.isLoading) {
    return (
      <div className="mb-5" data-testid="admin-feedback-overview-loading">
        <StatTilesSkeleton
          count={props.isCloud ? 3 : 4}
          gridClassName={gridClassName}
        />
      </div>
    );
  }

  const { metrics } = props;

  const answersSubline: string =
    metrics.productAnswersWithDetails > 0
      ? translator.translatePlural(
          {
            one: "{{count}} with comment",
            other: "{{count}} with comments",
          },
          metrics.productAnswersWithDetails,
        )
      : translator.translatePlural(
          {
            one: "Last {{count}} day",
            other: "Last {{count}} days",
          },
          props.sinceDays,
        );

  const attentionToneClass: string =
    metrics.totalNeedsAttention > 0
      ? "text-amber-600"
      : metrics.totalAnswers > 0
        ? "text-emerald-600"
        : "text-gray-900";

  const attentionSubline: string =
    metrics.totalNeedsAttention > 0
      ? translator.translateText("Hard setups & negative ratings") ||
        "Hard setups & negative ratings"
      : translator.translateText("No issues flagged") || "No issues flagged";

  const askAiSubline: string =
    metrics.askAiTotal > 0
      ? translator.translatePlural(
          {
            one: "{{helpful}} of {{count}} rated",
            other: "{{helpful}} of {{count}} rated",
          },
          metrics.askAiTotal,
          { helpful: translator.formatNumber(metrics.askAiHelpful) },
        )
      : translator.translateText("No ratings yet") || "No ratings yet";

  const docsRated: number = metrics.docsHelpful + metrics.docsNotHelpful;
  const docsSubline: string =
    docsRated > 0
      ? translator.translatePlural(
          {
            one: "{{helpful}} of {{count}} rated",
            other: "{{helpful}} of {{count}} rated",
          },
          docsRated,
          { helpful: translator.formatNumber(metrics.docsHelpful) },
        )
      : props.isKeepingDocsFeedback
        ? translator.translateText("No answers yet") || "No answers yet"
        : translator.translateText("Turn on in Settings") ||
          "Turn on in Settings";

  return (
    <div
      className={`mb-5 ${gridClassName}`}
      data-testid="admin-feedback-overview"
    >
      <InfoCard
        title="Total Answers"
        paddingClassName="p-4 sm:p-5"
        isSelected={
          props.activeTab === FeedbackTabName.Responses &&
          props.quickFilter === FeedbackQuickFilter.All
        }
        onClick={props.onSelectTotalAnswers}
        dataTestId="admin-feedback-kpi-answers"
        value={
          <div>
            <p className="text-2xl font-semibold tabular-nums text-gray-900">
              {translator.formatNumber(metrics.totalAnswers)}
            </p>
            <p className="mt-1 text-xs text-gray-500">{answersSubline}</p>
          </div>
        }
      />

      <InfoCard
        title="Needs attention"
        paddingClassName="p-4 sm:p-5"
        isSelected={
          props.activeTab === FeedbackTabName.Responses &&
          props.quickFilter === FeedbackQuickFilter.NeedsAttention
        }
        onClick={props.onSelectNeedsAttention}
        dataTestId="admin-feedback-kpi-attention"
        value={
          <div>
            <p
              className={`text-2xl font-semibold tabular-nums ${attentionToneClass}`}
            >
              {translator.formatNumber(metrics.totalNeedsAttention)}
            </p>
            <p className="mt-1 text-xs text-gray-500">{attentionSubline}</p>
          </div>
        }
      />

      <InfoCard
        title="Ask AI Helpful"
        paddingClassName="p-4 sm:p-5"
        isSelected={props.activeTab === FeedbackTabName.AskAi}
        onClick={props.onSelectAskAi}
        dataTestId="admin-feedback-kpi-ask-ai"
        value={
          <div>
            <p className="text-2xl font-semibold tabular-nums text-gray-900">
              {metrics.askAiHelpfulPercent !== null ? (
                formatFeedbackPercent(metrics.askAiHelpfulPercent, language)
              ) : (
                <EmptyFigure />
              )}
            </p>
            <p className="mt-1 text-xs text-gray-500">{askAiSubline}</p>
          </div>
        }
      />

      {!props.isCloud ? (
        <InfoCard
          title="Docs Helpful"
          paddingClassName="p-4 sm:p-5"
          isSelected={props.activeTab === FeedbackTabName.DocsPages}
          onClick={props.onSelectDocs}
          dataTestId="admin-feedback-kpi-docs"
          value={
            <div>
              <p className="text-2xl font-semibold tabular-nums text-gray-900">
                {metrics.docsHelpfulPercent !== null ? (
                  formatFeedbackPercent(metrics.docsHelpfulPercent, language)
                ) : props.isKeepingDocsFeedback ? (
                  <EmptyFigure />
                ) : (
                  <span className="text-gray-500">
                    {translator.translateText("Off")}
                  </span>
                )}
              </p>
              <p className="mt-1 text-xs text-gray-500">{docsSubline}</p>
            </div>
          }
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default FeedbackOverviewStrip;
