import { formatFeedbackPercent } from "./FeedbackHelpers";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import {
  DOCS_FEEDBACK_REASON_TITLES,
  DocsPageFeedbackSummary,
} from "Common/Types/ProductFeedback/ProductFeedback";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import StackedProgressBar from "Common/UI/Components/StackedProgressBar/StackedProgressBar";
import Table from "Common/UI/Components/Table/Table";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import Column from "Common/UI/Components/Table/Types/Column";
import FieldType from "Common/UI/Components/Types/FieldType";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

export interface FeedbackDocsPanelProps {
  docsPages: Array<DocsPageFeedbackSummary>;
  sinceDays: number;
  isLoading: boolean;
  error: string;
  isKeepingDocsFeedback: boolean;
  onRefresh: () => void;
  onOpenSettings: () => void;
  onInspectPage: (docsPage: string) => void;
}

const FeedbackDocsPanel: FunctionComponent<FeedbackDocsPanelProps> = (
  props: FeedbackDocsPanelProps,
): ReactElement => {
  const { i18n } = useTranslation();
  const translator: Translator = useTranslator();
  const language: string = i18n.resolvedLanguage || i18n.language || "en";

  const totalHelpful: number = props.docsPages.reduce(
    (sum: number, page: DocsPageFeedbackSummary): number => {
      return sum + page.helpful;
    },
    0,
  );
  const totalNotHelpful: number = props.docsPages.reduce(
    (sum: number, page: DocsPageFeedbackSummary): number => {
      return sum + page.notHelpful;
    },
    0,
  );
  const totalRated: number = totalHelpful + totalNotHelpful;

  const docsColumns: Array<Column<DocsPageFeedbackSummary>> = [
    {
      id: "page",
      key: "page",
      title: "Page",
      type: FieldType.Element,
      disableSort: true,
      wrapContent: true,
      wrapMaxWidthClassName: "max-w-sm",
      getElement: (row: DocsPageFeedbackSummary): ReactElement => {
        return (
          <a
            href={`/docs/${row.page}`}
            target="_blank"
            rel="noopener noreferrer"
            className="break-all text-sm font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
            dir="ltr"
            data-testid="admin-feedback-docs-page"
          >
            {row.page}
          </a>
        );
      },
    },
    {
      id: "helpful",
      key: "helpful",
      title: "Helpful",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: DocsPageFeedbackSummary): ReactElement => {
        return (
          <span className="tabular-nums text-emerald-700">
            {translator.formatNumber(row.helpful)}
          </span>
        );
      },
    },
    {
      id: "notHelpful",
      key: "notHelpful",
      title: "Not Helpful",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: DocsPageFeedbackSummary): ReactElement => {
        return (
          <span
            className={
              row.notHelpful > 0
                ? "font-medium tabular-nums text-amber-700"
                : "tabular-nums text-gray-600"
            }
            data-testid="admin-feedback-docs-not-helpful"
          >
            {translator.formatNumber(row.notHelpful)}
          </span>
        );
      },
    },
    {
      id: "helpfulness",
      key: "answers",
      title: "Helpfulness",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (row: DocsPageFeedbackSummary): ReactElement => {
        const rated: number = row.helpful + row.notHelpful;

        if (rated === 0) {
          return <TableEmptyValue />;
        }

        const percent: number = Math.round((row.helpful / rated) * 100);
        const barColor: string =
          percent >= 70
            ? "bg-emerald-500"
            : percent >= 40
              ? "bg-amber-400"
              : "bg-red-500";

        return (
          <div className="flex items-center gap-2.5">
            <div
              className="h-2 w-20 overflow-hidden rounded-full bg-gray-200"
              aria-hidden="true"
            >
              <div
                className={`h-full rounded-full ${barColor}`}
                style={{ width: `${percent}%` }}
              />
            </div>
            <span className="text-xs font-medium tabular-nums text-gray-700">
              {formatFeedbackPercent(percent, language)}
            </span>
          </div>
        );
      },
    },
    {
      id: "reasons",
      key: "reasons",
      title: "What Went Wrong",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (row: DocsPageFeedbackSummary): ReactElement => {
        if (row.reasons.length === 0) {
          return <TableEmptyValue />;
        }

        return (
          <ul className="space-y-0.5" data-testid="admin-feedback-docs-reasons">
            {row.reasons.map(
              (reason: {
                reason: keyof typeof DOCS_FEEDBACK_REASON_TITLES;
                answers: number;
              }): ReactElement => {
                // The reason and how many said it, set apart by " · ".
                return (
                  <li
                    key={reason.reason}
                    className="flex flex-wrap gap-x-1.5 text-sm text-gray-700"
                  >
                    <span>
                      {translator.translateText(
                        DOCS_FEEDBACK_REASON_TITLES[reason.reason],
                      )}
                    </span>
                    <span className="text-gray-500" aria-hidden="true">
                      <InlineSeparator markOnly />
                    </span>
                    <span className="font-medium tabular-nums text-gray-900">
                      {translator.formatNumber(reason.answers)}
                    </span>
                  </li>
                );
              },
            )}
          </ul>
        );
      },
    },
    {
      title: "Actions",
      type: FieldType.Actions,
    },
  ];

  const cardDescription: string =
    translator.translateTemplate(
      "How people answered “Was this page helpful?” on this server's docs in the last {{days}} days: the pages that failed them first.",
      {
        days: translator.formatNumber(props.sinceDays),
      },
    ) || "";

  if (
    !props.isLoading &&
    !props.error &&
    !props.isKeepingDocsFeedback &&
    props.docsPages.length === 0
  ) {
    return (
      <Card title="Docs Pages" description={cardDescription}>
        <TableEmptyState
          kind={TableEmptyStateKind.Empty}
          icon={IconProp.Book}
          title="Docs feedback is turned off"
          description="Turn on Docs Feedback in Settings to keep “Was this page helpful?” answers on this server."
          isCompact={true}
          isCardBody={true}
          dataTestId="admin-feedback-docs-off"
          actions={[
            {
              title: "Open Settings",
              icon: IconProp.Settings,
              onClick: props.onOpenSettings,
              dataTestId: "admin-feedback-docs-open-settings",
            },
          ]}
        />
      </Card>
    );
  }

  return (
    <Card title="Docs Pages" description={cardDescription}>
      {totalRated > 0 ? (
        <div
          className="mb-5 rounded-lg border border-gray-200 bg-gray-50/50 p-4"
          data-testid="admin-feedback-docs-summary"
        >
          <div className="mb-2.5 flex flex-wrap items-baseline justify-between gap-2">
            <p className="text-sm text-gray-600">
              {translator.translatePlural(
                {
                  one: "{{helpful}} of {{count}} rated answer was helpful.",
                  other: "{{helpful}} of {{count}} rated answers were helpful.",
                },
                totalRated,
                { helpful: translator.formatNumber(totalHelpful) },
              )}
            </p>
            <span className="text-sm font-semibold tabular-nums text-gray-900">
              {formatFeedbackPercent(
                Math.round((totalHelpful / totalRated) * 100),
                language,
              )}
            </span>
          </div>
          <StackedProgressBar
            heightClassName="h-2"
            totalValue={totalRated}
            segments={[
              {
                value: totalHelpful,
                color: "bg-emerald-500",
                label: translator.translateText("Helpful") || "Helpful",
              },
              {
                value: totalNotHelpful,
                color: "bg-amber-400",
                label:
                  translator.translateText("Not helpful") || "Not helpful",
              },
            ]}
          />
        </div>
      ) : (
        <></>
      )}

      {!props.isLoading && !props.error && props.docsPages.length === 0 ? (
        <TableEmptyState
          kind={TableEmptyStateKind.Empty}
          icon={IconProp.Book}
          title="No answers yet"
          description="Pages appear here as people answer “Was this page helpful?” at the foot of a docs page."
          isCompact={true}
          dataTestId="admin-feedback-docs-empty"
        />
      ) : (
        <Table<DocsPageFeedbackSummary>
          id="admin-feedback-docs"
          columnWidthsKey="admin-feedback-docs"
          data={props.docsPages}
          columns={docsColumns}
          singularLabel="Page"
          pluralLabel="Pages"
          currentPageNumber={1}
          totalItemsCount={props.docsPages.length}
          itemsOnPage={Math.max(props.docsPages.length, 1)}
          disablePagination={true}
          error={props.error}
          isLoading={props.isLoading}
          onNavigateToPage={() => {}}
          sortBy={null}
          sortOrder={SortOrder.Descending}
          onSortChanged={() => {
            // The server's order: the pages that failed people first.
          }}
          onRefreshClick={props.onRefresh}
          actionButtons={[
            {
              title: "View answers",
              icon: IconProp.ArrowRight,
              buttonStyleType: ButtonStyleType.SECONDARY_LINK,
              onClick: async (
                row: DocsPageFeedbackSummary,
                onCompleteAction: () => void,
              ): Promise<void> => {
                props.onInspectPage(row.page);
                onCompleteAction();
              },
            },
          ]}
        />
      )}
    </Card>
  );
};

export default FeedbackDocsPanel;
