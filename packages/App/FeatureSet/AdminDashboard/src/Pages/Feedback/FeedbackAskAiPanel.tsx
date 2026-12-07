import { formatFeedbackPercent } from "./FeedbackHelpers";
import {
  AskAiSourceCount,
  getAskAiSourceTitle,
} from "Common/Types/AI/AskAiRatings";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { AskAiRatedDownAnswer } from "Common/Types/ProductFeedback/ProductFeedback";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import StackedProgressBar from "Common/UI/Components/StackedProgressBar/StackedProgressBar";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export interface FeedbackAskAiPanelProps {
  isCloud: boolean;
  isLoading: boolean;
  error: string;
  helpful: number;
  notHelpful: number;
  ratedDown: Array<AskAiRatedDownAnswer> | null;
  ratedDownDrewOn: Array<AskAiSourceCount>;
  onRefresh: () => void;
}

const FeedbackAskAiPanel: FunctionComponent<FeedbackAskAiPanelProps> = (
  props: FeedbackAskAiPanelProps,
): ReactElement => {
  const { i18n } = useTranslation();
  const translator: Translator = useTranslator();
  const language: string = i18n.resolvedLanguage || i18n.language || "en";

  const totalRated: number = props.helpful + props.notHelpful;
  const helpfulPercent: number =
    totalRated > 0 ? Math.round((props.helpful / totalRated) * 100) : 0;
  const maxSourceAnswers: number = props.ratedDownDrewOn.reduce(
    (max: number, source: AskAiSourceCount): number => {
      return Math.max(max, source.answers);
    },
    1,
  );

  const renderBody: () => ReactElement = (): ReactElement => {
    if (props.isLoading && totalRated === 0 && !props.error) {
      return <DetailListSkeleton fields={3} />;
    }

    if (props.error) {
      return (
        <ErrorMessage
          message={props.error}
          onRefreshClick={props.onRefresh}
        />
      );
    }

    if (totalRated === 0) {
      return (
        <TableEmptyState
          kind={TableEmptyStateKind.Empty}
          icon={IconProp.Sparkles}
          title="No answers rated yet"
          description="When people rate Ask AI's answers with a thumb, how they rated them shows up here."
          isCompact={true}
          dataTestId="admin-feedback-ask-ai-empty"
        />
      );
    }

    return (
      <>
        <div className="grid grid-cols-1 gap-x-10 gap-y-6 md:grid-cols-2">
          <div className="min-w-0 space-y-4">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <p className="text-sm text-gray-600">
                {translator.translatePlural(
                  {
                    one: "{{helpful}} of {{count}} rated answer was helpful.",
                    other:
                      "{{helpful}} of {{count}} rated answers were helpful.",
                  },
                  totalRated,
                  { helpful: translator.formatNumber(props.helpful) },
                )}
              </p>
              <span className="text-lg font-semibold tabular-nums text-gray-900">
                {formatFeedbackPercent(helpfulPercent, language)}
              </span>
            </div>

            <StackedProgressBar
              heightClassName="h-2.5"
              totalValue={totalRated}
              segments={[
                {
                  value: props.helpful,
                  color: "bg-emerald-500",
                  label: translator.translateText("Helpful") || "Helpful",
                },
                {
                  value: props.notHelpful,
                  color: "bg-amber-400",
                  label:
                    translator.translateText("Not helpful") || "Not helpful",
                },
              ]}
            />

            <div className="grid grid-cols-2 gap-3 pt-1">
              <InfoCard
                title="Helpful"
                paddingClassName="p-4"
                value={
                  <span className="text-xl font-semibold tabular-nums text-emerald-700">
                    {translator.formatNumber(props.helpful)}
                  </span>
                }
                dataTestId="admin-feedback-ask-ai-helpful"
              />
              <InfoCard
                title="Not helpful"
                paddingClassName="p-4"
                value={
                  <span className="text-xl font-semibold tabular-nums text-amber-700">
                    {translator.formatNumber(props.notHelpful)}
                  </span>
                }
                dataTestId="admin-feedback-ask-ai-not-helpful"
              />
            </div>
          </div>

          <div className="min-w-0">
            {props.ratedDownDrewOn.length > 0 ? (
              <div data-testid="admin-feedback-ask-ai-drew-on">
                <p className="mb-2 text-xs font-medium text-gray-500">
                  {translator.translateText("What the answers rated down read")}
                </p>
                <dl className="divide-y divide-gray-100 rounded-lg border border-gray-200 bg-gray-50/50 px-4">
                  {props.ratedDownDrewOn.map(
                    (source: AskAiSourceCount): ReactElement => {
                      const title: string = getAskAiSourceTitle(source.source);
                      const widthPercent: number = Math.max(
                        8,
                        Math.round((source.answers / maxSourceAnswers) * 100),
                      );

                      return (
                        <div
                          key={source.source}
                          className="flex items-center justify-between gap-4 py-2.5 text-sm"
                          data-testid="admin-feedback-ask-ai-source"
                        >
                          <dt className="min-w-0 truncate text-gray-700">
                            {translator.translateText(title) || title}
                          </dt>
                          <div className="flex flex-shrink-0 items-center gap-3">
                            <div
                              className="hidden h-2 w-24 overflow-hidden rounded-full bg-gray-200 sm:block"
                              aria-hidden="true"
                            >
                              <div
                                className="h-full rounded-full bg-amber-400"
                                style={{ width: `${widthPercent}%` }}
                              />
                            </div>
                            <dd className="w-8 text-end font-medium tabular-nums text-gray-900">
                              {translator.formatNumber(source.answers)}
                            </dd>
                          </div>
                        </div>
                      );
                    },
                  )}
                </dl>
              </div>
            ) : (
              <div className="rounded-lg border border-gray-200 bg-gray-50/50 p-4">
                <p className="mb-1 text-xs font-medium text-gray-500">
                  {translator.translateText("What the answers rated down read")}
                </p>
                <p className="text-sm text-gray-600">
                  {translator.translateText("No answer was rated down.")}
                </p>
              </div>
            )}
          </div>
        </div>

        {props.ratedDown && props.ratedDown.length > 0 ? (
          <div className="mt-6 border-t border-gray-200 pt-5">
            <p className="mb-3 text-xs font-medium text-gray-500">
              {translator.translateText("Questions behind rated-down answers")}
            </p>
            <ul
              className="divide-y divide-gray-100 rounded-lg border border-gray-200"
              data-testid="admin-feedback-ask-ai-rated-down"
            >
              {props.ratedDown.map(
                (answer: AskAiRatedDownAnswer, index: number): ReactElement => {
                  return (
                    <li key={index} className="px-4 py-3">
                      <p className="whitespace-pre-wrap break-words text-sm text-gray-900">
                        <bdi>{answer.question}</bdi>
                      </p>
                      <p className="mt-1 text-xs text-gray-500">
                        {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                          answer.ratedAt,
                        )}
                      </p>
                    </li>
                  );
                },
              )}
            </ul>
          </div>
        ) : (
          <></>
        )}
      </>
    );
  };

  return (
    <Card
      title="Ask AI Answers"
      description={
        props.isCloud
          ? "How people rated Ask AI's answers in the last 90 days, and what the answers rated down read. The questions belong to each project, so none is shown."
          : "How people rated Ask AI's answers in the last 90 days, what the answers rated down read, and the questions behind them."
      }
    >
      <div data-testid="admin-feedback-ask-ai">{renderBody()}</div>
    </Card>
  );
};

export default FeedbackAskAiPanel;
