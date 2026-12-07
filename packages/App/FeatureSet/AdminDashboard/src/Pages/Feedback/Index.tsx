import FeedbackAskAiPanel from "./FeedbackAskAiPanel";
import FeedbackDocsPanel from "./FeedbackDocsPanel";
import {
  FeedbackOverviewMetrics,
  FeedbackPageDisplay,
  FeedbackQuickFilter,
  FeedbackTabName,
  computeFeedbackOverviewMetrics,
  getFeedbackAnswerTone,
  getFeedbackPageDisplay,
  getFeedbackTopicTone,
} from "./FeedbackHelpers";
import FeedbackOverviewStrip from "./FeedbackOverviewStrip";
import FeedbackSettingsPanel from "./FeedbackSettingsPanel";
import PageMap from "../../Utils/PageMap";
import {
  deleteFeedbackAnswer,
  fetchFeedbackList,
  fetchFeedbackSummary,
} from "../../Utils/ProductFeedback";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { AskAiSourceCount } from "Common/Types/AI/AskAiRatings";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import {
  AskAiRatedDownAnswer,
  DOCS_FEEDBACK_REASON_TITLES,
  DocsPageFeedbackSummary,
  PRODUCT_FEEDBACK_KIND_TITLES,
  PRODUCT_FEEDBACK_KINDS,
  PRODUCT_FEEDBACK_LIST_PAGE_SIZE,
  PRODUCT_FEEDBACK_RETENTION_IN_DAYS,
  ProductFeedbackAdminSummary,
  ProductFeedbackKind,
  ProductFeedbackListItem,
  ProductFeedbackListPage,
  ProductFeedbackTopicSummary,
  getProductFeedbackTopicTitle,
  isDocsFeedbackReason,
} from "Common/Types/ProductFeedback/ProductFeedback";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import BreakableName from "Common/UI/Components/BreakableName/BreakableName";
import Card from "Common/UI/Components/Card/Card";
import { DELETE_IRREVERSIBLE_SENTENCE } from "Common/UI/Components/DeleteConfirmation/DeleteConfirmationMessage";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FilterButtons from "Common/UI/Components/FilterButtons/FilterButtons";
import Input from "Common/UI/Components/Input/Input";
import Page from "Common/UI/Components/Page/Page";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Table from "Common/UI/Components/Table/Table";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import Column from "Common/UI/Components/Table/Types/Column";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import FieldType from "Common/UI/Components/Types/FieldType";
import { BILLING_ENABLED } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * FEEDBACK (/admin/feedback): WHAT PEOPLE TOLD THIS SERVER (issues #6832, #13005).
 *
 * Organized for fast scanning and triage:
 *   - Top KPI strip: total answers (90d), items needing attention, Ask AI
 *     helpfulness, and (self-hosted) Docs helpfulness. Clicking any tile
 *     opens its matching view or filter.
 *   - Responses (What People Said): searchable, filterable feed of every
 *     answer, newest first, with semantic rating pills, human-readable page
 *     labels alongside anonymized routes, retention notice, and delete with
 *     quoted-words confirmation (#7366).
 *   - By Question: last 90 days aggregated by question/setup (hardest first),
 *     with visual indicators and one-click drill-down into Responses.
 *   - Ask AI: helpfulness bar, compact source breakdown for rated-down
 *     answers (#7365), and (self-hosted) the questions behind them.
 *   - Docs Pages (self-hosted, #7209): docs helpfulness bar, failing pages
 *     first with reasons and drill-down into Responses.
 *   - Settings: Ask People for Feedback, Docs Feedback (self-hosted), and
 *     the server's retention and privacy summary grouped in one place.
 */

export const FEEDBACK_PAGE_TITLE: string = "Feedback";

const ALL_KINDS: string = "all";
const SEARCH_DEBOUNCE_MS: number = 250;

const FeedbackPage: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  const [activeTab, setActiveTab] = useState<FeedbackTabName>(
    FeedbackTabName.Responses,
  );

  const [summary, setSummary] = useState<ProductFeedbackAdminSummary | null>(
    null,
  );
  const [summaryError, setSummaryError] = useState<string>("");
  const [isSummaryLoading, setIsSummaryLoading] = useState<boolean>(true);

  const [kind, setKind] = useState<string>(ALL_KINDS);
  const [topicFilter, setTopicFilter] = useState<string>("");
  const [quickFilter, setQuickFilter] = useState<FeedbackQuickFilter>(
    FeedbackQuickFilter.All,
  );
  const [searchInput, setSearchInput] = useState<string>("");
  const [debouncedSearch, setDebouncedSearch] = useState<string>("");

  const [pageNumber, setPageNumber] = useState<number>(1);
  const [itemsOnPage, setItemsOnPage] = useState<number>(
    PRODUCT_FEEDBACK_LIST_PAGE_SIZE,
  );
  const [list, setList] = useState<ProductFeedbackListPage | null>(null);
  const [unfilteredListCount, setUnfilteredListCount] = useState<number | null>(
    null,
  );
  const [listError, setListError] = useState<string>("");
  const [isListLoading, setIsListLoading] = useState<boolean>(true);
  const [refreshCount, setRefreshCount] = useState<number>(0);

  // Switch states reported by Settings' ModelSwitchCards once loaded.
  const [isAskingFeedback, setIsAskingFeedback] = useState<boolean | null>(
    null,
  );
  const [isKeepingDocsFeedback, setIsKeepingDocsFeedback] =
    useState<boolean>(false);

  useEffect(() => {
    const trimmed: string = searchInput.trim();

    if (!trimmed) {
      setDebouncedSearch("");
      return undefined;
    }

    const handle: ReturnType<typeof setTimeout> = setTimeout(() => {
      setDebouncedSearch(trimmed);
      setPageNumber(1);
    }, SEARCH_DEBOUNCE_MS);

    return () => {
      clearTimeout(handle);
    };
  }, [searchInput]);

  useEffect(() => {
    setIsSummaryLoading(true);
    fetchFeedbackSummary()
      .then((answer: ProductFeedbackAdminSummary) => {
        setSummary(answer);
        setSummaryError("");
      })
      .catch((err: unknown) => {
        setSummaryError(API.getFriendlyMessage(err));
      })
      .finally(() => {
        setIsSummaryLoading(false);
      });
  }, [refreshCount]);

  useEffect(() => {
    setIsListLoading(true);
    const isUnfiltered: boolean =
      kind === ALL_KINDS &&
      !topicFilter &&
      quickFilter === FeedbackQuickFilter.All &&
      !debouncedSearch;

    fetchFeedbackList({
      kind: kind === ALL_KINDS ? null : (kind as ProductFeedbackKind),
      skip: (pageNumber - 1) * itemsOnPage,
      limit: itemsOnPage,
      ...(topicFilter ? { topic: topicFilter } : {}),
      ...(quickFilter === FeedbackQuickFilter.WithComments
        ? { onlyWithDetails: true }
        : {}),
      ...(quickFilter === FeedbackQuickFilter.NeedsAttention
        ? { onlyNeedsAttention: true }
        : {}),
      ...(debouncedSearch ? { search: debouncedSearch } : {}),
    })
      .then((answer: ProductFeedbackListPage) => {
        setList(answer);
        if (isUnfiltered) {
          setUnfilteredListCount(answer.count);
        }
        setListError("");
      })
      .catch((err: unknown) => {
        setListError(API.getFriendlyMessage(err));
      })
      .finally(() => {
        setIsListLoading(false);
      });
  }, [
    kind,
    topicFilter,
    quickFilter,
    debouncedSearch,
    pageNumber,
    itemsOnPage,
    refreshCount,
  ]);

  const kindTitle: (value: ProductFeedbackKind) => string = (
    value: ProductFeedbackKind,
  ): string => {
    const title: string = PRODUCT_FEEDBACK_KIND_TITLES[value] || value;
    return translator.translateText(title) || title;
  };

  const topicTitle: (data: {
    kind: ProductFeedbackKind;
    topic: string;
  }) => string = (data: {
    kind: ProductFeedbackKind;
    topic: string;
  }): string => {
    const title: string = getProductFeedbackTopicTitle(data);
    return translator.translateText(title) || title;
  };

  // What an answer is, in a few words: its topic and when it was given.
  const answerName: (row: ProductFeedbackListItem) => string = (
    row: ProductFeedbackListItem,
  ): string => {
    const about: string = topicTitle(row);

    return row.createdAt
      ? `${about} · ${OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(row.createdAt)}`
      : about;
  };

  const answerOf: (data: {
    score: number | null;
    isPositive: boolean | null;
    kind: ProductFeedbackKind;
    reason?: string | null | undefined;
  }) => string = (data: {
    score: number | null;
    isPositive: boolean | null;
    kind: ProductFeedbackKind;
    reason?: string | null | undefined;
  }): string => {
    if (data.score !== null) {
      return (
        translator.translateTemplate("{{score}} of 5", {
          score: translator.formatNumber(data.score),
        }) || ""
      );
    }

    if (data.isPositive === null) {
      return "";
    }

    if (data.kind === ProductFeedbackKind.CheckIn) {
      return (
        (data.isPositive
          ? translator.translateText("Yes")
          : translator.translateText("Not yet")) || ""
      );
    }

    // A docs page: helpful or not, and for a no, what went wrong (#7209).
    if (data.kind === ProductFeedbackKind.DocsPage) {
      if (data.isPositive) {
        return translator.translateText("Helpful") || "";
      }

      return isDocsFeedbackReason(data.reason)
        ? translator.translateTemplate("Not helpful: {{reason}}", {
            reason:
              translator.translateText(
                DOCS_FEEDBACK_REASON_TITLES[data.reason],
              ) || DOCS_FEEDBACK_REASON_TITLES[data.reason],
          }) || ""
        : translator.translateText("Not helpful") || "";
    }

    return (
      (data.isPositive
        ? translator.translateText("Clear")
        : translator.translateText("Not clear")) || ""
    );
  };

  const triggerRefresh: () => void = (): void => {
    setRefreshCount((count: number): number => {
      return count + 1;
    });
  };

  const clearResponseFilters: () => void = (): void => {
    setKind(ALL_KINDS);
    setTopicFilter("");
    setQuickFilter(FeedbackQuickFilter.All);
    setSearchInput("");
    setDebouncedSearch("");
    setPageNumber(1);
  };

  const inspectTopicResponses: (
    nextKind: ProductFeedbackKind,
    nextTopic: string,
  ) => void = (nextKind: ProductFeedbackKind, nextTopic: string): void => {
    setKind(nextKind);
    setTopicFilter(nextTopic);
    setQuickFilter(FeedbackQuickFilter.All);
    setSearchInput("");
    setDebouncedSearch("");
    setPageNumber(1);
    setActiveTab(FeedbackTabName.Responses);
  };

  const hasActiveFilters: boolean =
    kind !== ALL_KINDS ||
    Boolean(topicFilter) ||
    quickFilter !== FeedbackQuickFilter.All ||
    Boolean(debouncedSearch);

  const summaryColumns: Array<Column<ProductFeedbackTopicSummary>> = [
    {
      id: "question",
      key: "topic",
      title: "Question",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: ProductFeedbackTopicSummary): ReactElement => {
        return (
          <div className="min-w-0">
            <p className="font-medium text-gray-900">{topicTitle(row)}</p>
            <p className="text-xs text-gray-500">{kindTitle(row.kind)}</p>
          </div>
        );
      },
    },
    {
      id: "answers",
      key: "answers",
      title: "Answers",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: ProductFeedbackTopicSummary): ReactElement => {
        return (
          <span className="font-medium tabular-nums text-gray-900">
            {translator.formatNumber(row.answers)}
          </span>
        );
      },
    },
    {
      id: "result",
      key: "averageScore",
      title: "How It Went",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: ProductFeedbackTopicSummary): ReactElement => {
        if (row.averageScore !== null) {
          const scoreLabel: string =
            translator.translateTemplate("{{score}} of 5", {
              score: translator.formatNumber(row.averageScore),
            }) || "";

          return (
            <div className="flex flex-wrap items-center gap-2">
              <Pill
                text={scoreLabel}
                isUserContent={true}
                tone={getFeedbackTopicTone(row)}
                size={PillSize.Small}
                isDotHidden={true}
              />
              <span
                className="text-sm text-gray-700"
                data-testid="admin-feedback-average"
              >
                {translator.translateTemplate(
                  "Average {{average}} of 5, {{hard}} found it hard",
                  {
                    average: translator.formatNumber(row.averageScore),
                    hard: translator.formatNumber(row.hardAnswers),
                  },
                )}
              </span>
            </div>
          );
        }

        // Give feedback asks no score and no yes or no.
        if (row.kind === ProductFeedbackKind.General) {
          return <TableEmptyValue />;
        }

        const rated: number = row.positiveAnswers + row.negativeAnswers;
        const yesPercent: number =
          rated > 0 ? Math.round((row.positiveAnswers / rated) * 100) : 0;

        return (
          <div className="flex flex-wrap items-center gap-2.5">
            {rated > 0 ? (
              <div
                className="max-sm:hidden h-2 w-16 overflow-hidden rounded-full bg-amber-300 sm:block"
                aria-hidden="true"
              >
                <div
                  className="h-full bg-emerald-500"
                  style={{ width: `${yesPercent}%` }}
                />
              </div>
            ) : (
              <></>
            )}
            <span className="text-sm text-gray-700">
              {translator.translateTemplate("{{yes}} yes, {{no}} no", {
                yes: translator.formatNumber(row.positiveAnswers),
                no: translator.formatNumber(row.negativeAnswers),
              })}
            </span>
          </div>
        );
      },
    },
    {
      id: "written",
      key: "answersWithDetails",
      title: "With Words",
      type: FieldType.Element,
      disableSort: true,
      hideOnMobile: true,
      getElement: (row: ProductFeedbackTopicSummary): ReactElement => {
        return (
          <span className="tabular-nums text-gray-700">
            {translator.formatNumber(row.answersWithDetails)}
          </span>
        );
      },
    },
    {
      title: "Actions",
      type: FieldType.Actions,
    },
  ];

  const listColumns: Array<Column<ProductFeedbackListItem>> = [
    {
      id: "about",
      key: "topic",
      title: "About",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: ProductFeedbackListItem): ReactElement => {
        return (
          <div className="min-w-0">
            <p className="font-medium text-gray-900">{topicTitle(row)}</p>
            <p className="text-xs text-gray-500">{kindTitle(row.kind)}</p>
          </div>
        );
      },
    },
    {
      id: "answer",
      key: "score",
      title: "Answer",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: ProductFeedbackListItem): ReactElement => {
        const answer: string = answerOf(row);

        // Give feedback is words only: no score, no yes or no.
        if (!answer) {
          return <TableEmptyValue />;
        }

        return (
          <Pill
            text={answer}
            isUserContent={true}
            tone={getFeedbackAnswerTone(row)}
            size={PillSize.Small}
            isDotHidden={true}
            isWrapping={true}
            isKeepingWordsWhole={true}
          />
        );
      },
    },
    {
      id: "details",
      key: "details",
      title: "What They Wrote",
      type: FieldType.Element,
      disableSort: true,
      wrapContent: true,
      wrapMaxWidthClassName: "max-w-lg",
      getElement: (row: ProductFeedbackListItem): ReactElement => {
        return row.details ? (
          <p
            className="whitespace-pre-wrap break-words text-gray-900"
            data-testid="admin-feedback-details"
          >
            <bdi>{row.details}</bdi>
          </p>
        ) : (
          <TableEmptyValue />
        );
      },
    },
    {
      id: "page",
      key: "page",
      title: "Page",
      type: FieldType.Element,
      disableSort: true,
      wrapContent: true,
      wrapMaxWidthClassName: "max-w-xs",
      hideOnMobile: true,
      getElement: (row: ProductFeedbackListItem): ReactElement => {
        if (!row.page) {
          return <TableEmptyValue />;
        }

        // A docs page opens on this server's docs, in the language it was read in.
        if (row.kind === ProductFeedbackKind.DocsPage) {
          return (
            <a
              href={row.page}
              target="_blank"
              rel="noopener noreferrer"
              aria-label={row.page}
              className="text-xs font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
              dir="ltr"
            >
              <BreakableName text={row.page} />
            </a>
          );
        }

        const display: FeedbackPageDisplay = getFeedbackPageDisplay(
          row.page,
          row.kind,
        );

        if (display.labelKey) {
          return (
            <div className="min-w-0">
              <p className="text-sm font-medium text-gray-900">
                {translator.translateText(display.labelKey)}
              </p>
              <code
                className="block text-xs text-gray-500"
                dir="ltr"
                title={display.fullRoute}
              >
                <BreakableName text={display.shortRoute} />
              </code>
            </div>
          );
        }

        return (
          <code
            className="text-xs text-gray-600"
            dir="ltr"
            title={display.fullRoute}
          >
            <BreakableName text={display.shortRoute} />
          </code>
        );
      },
    },
    {
      id: "when",
      key: "createdAt",
      title: "When",
      type: FieldType.Element,
      disableSort: true,
      getElement: (row: ProductFeedbackListItem): ReactElement => {
        if (!row.createdAt && !row.version) {
          return <TableEmptyValue />;
        }

        return (
          <div className="min-w-0">
            {row.createdAt ? (
              <span className="block whitespace-nowrap text-gray-700">
                {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                  row.createdAt,
                )}
              </span>
            ) : (
              <TableEmptyValue />
            )}
            {row.version ? (
              <span
                className="block text-xs text-gray-500"
                dir="ltr"
                data-testid="admin-feedback-version"
              >
                {row.version}
              </span>
            ) : (
              <></>
            )}
          </div>
        );
      },
    },
    // Where the table draws each row's Delete (actionButtons, #7366).
    {
      title: "Actions",
      type: FieldType.Actions,
    },
  ];

  const kindOptions: Array<DropdownOption> = [
    {
      value: ALL_KINDS,
      label: translator.translateText("Every kind") || "Every kind",
    },
    ...PRODUCT_FEEDBACK_KINDS.map(
      (value: ProductFeedbackKind): DropdownOption => {
        return { value: value, label: kindTitle(value) };
      },
    ),
  ];

  const topics: Array<ProductFeedbackTopicSummary> = summary?.topics || [];
  const docsPages: Array<DocsPageFeedbackSummary> = summary?.docsPages || [];
  const ratedDown: Array<AskAiRatedDownAnswer> | null =
    summary?.askAi.ratedDown || null;
  const ratedDownDrewOn: Array<AskAiSourceCount> =
    summary?.askAi.ratedDownDrewOn || [];
  const sinceDays: number = summary?.sinceDays || 90;
  const retentionInDays: number =
    summary?.retentionInDays || PRODUCT_FEEDBACK_RETENTION_IN_DAYS;
  const metrics: FeedbackOverviewMetrics = computeFeedbackOverviewMetrics(
    summary,
    BILLING_ENABLED,
  );

  const activeTopicLabel: string =
    topicFilter && kind !== ALL_KINDS
      ? topicTitle({
          kind: kind as ProductFeedbackKind,
          topic: topicFilter,
        })
      : topicFilter;

  const responsesPanel: ReactElement = (
    <Card
      title="What People Said"
      description={translator.translatePlural(
        {
          one: "Every answer, newest first. Answers are kept {{count}} day, then deleted. Each carries the page, as a route with no ids, and the OneUptime version, and names no person or project.",
          other:
            "Every answer, newest first. Answers are kept {{count}} days, then deleted. Each carries the page, as a route with no ids, and the OneUptime version, and names no person or project.",
        },
        retentionInDays,
      )}
    >
      <div
        className="mb-4 flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between"
        data-testid="admin-feedback-filters"
      >
        <div className="flex flex-1 flex-col gap-3 sm:flex-row sm:items-center">
          <div className="w-full sm:max-w-xs">
            <Input
              value={searchInput}
              onChange={(value: string) => {
                setSearchInput(value);
                if (!value.trim()) {
                  setPageNumber(1);
                }
              }}
              placeholder="Search comments, pages, or versions..."
              ariaLabel="Search"
              dataTestId="admin-feedback-search"
              isSearchOrFilter={true}
            />
          </div>

          <div className="w-full sm:w-52">
            <Dropdown
              options={kindOptions}
              value={kindOptions.find((option: DropdownOption): boolean => {
                return option.value === kind;
              })}
              isClearable={false}
              ariaLabel="Kind"
              dataTestId="admin-feedback-kind"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                setKind(typeof value === "string" ? value : ALL_KINDS);
                setTopicFilter("");
                setPageNumber(1);
              }}
            />
          </div>
        </div>

        <FilterButtons
          ariaLabel="Filter responses"
          dataTestId="admin-feedback-quick-filter"
          selectedValue={quickFilter}
          onSelect={(value: string) => {
            setQuickFilter(value as FeedbackQuickFilter);
            setPageNumber(1);
          }}
          options={[
            {
              label: "All",
              value: FeedbackQuickFilter.All,
            },
            {
              label: "Needs attention",
              value: FeedbackQuickFilter.NeedsAttention,
            },
            {
              label: "With comments",
              value: FeedbackQuickFilter.WithComments,
            },
          ]}
        />
      </div>

      {hasActiveFilters ? (
        <div
          className="mb-4 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2"
          data-testid="admin-feedback-active-filters"
        >
          <div className="flex flex-wrap items-center gap-2">
            {activeTopicLabel ? (
              <Pill
                text={
                  translator.translateTemplate("Topic: {{topic}}", {
                    topic: activeTopicLabel,
                  }) || activeTopicLabel
                }
                isUserContent={true}
                tone={PillTone.Info}
                size={PillSize.Small}
                isDotHidden={true}
                dataTestId="admin-feedback-topic-pill"
              />
            ) : (
              <></>
            )}
            <span className="text-xs text-gray-600">
              {translator.translatePlural(
                {
                  one: "{{count}} matching answer",
                  other: "{{count}} matching answers",
                },
                list?.count || 0,
              )}
            </span>
          </div>
          {isListLoading || (list?.items || []).length > 0 ? (
            <Button
              title="Clear filters"
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              buttonSize={ButtonSize.Small}
              onClick={clearResponseFilters}
              dataTestId="admin-feedback-clear-filters"
            />
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}

      {!isListLoading && !listError && (list?.items || []).length === 0 ? (
        hasActiveFilters ? (
          <TableEmptyState
            kind={TableEmptyStateKind.Filtered}
            icon={IconProp.Search}
            title="No matching answers"
            description="No answers match your current filters."
            isCompact={true}
            dataTestId="admin-feedback-list-filtered-empty"
            actions={[
              {
                title: "Clear filters",
                onClick: clearResponseFilters,
                dataTestId: "admin-feedback-empty-clear-filters",
              },
            ]}
          />
        ) : (
          <TableEmptyState
            kind={TableEmptyStateKind.Empty}
            icon={IconProp.ChatBubbleLeftRight}
            title="No answers yet"
            description="Answers appear here as people finish guided setups, rate explanations and send Give feedback."
            isCompact={true}
            dataTestId="admin-feedback-list-empty"
          />
        )
      ) : (
        <Table<ProductFeedbackListItem>
          id="admin-feedback-list"
          columnWidthsKey="admin-feedback-list"
          data={list?.items || []}
          columns={listColumns}
          singularLabel="Answer"
          pluralLabel="Answers"
          currentPageNumber={pageNumber}
          totalItemsCount={list?.count || 0}
          itemsOnPage={itemsOnPage}
          error={listError}
          isLoading={isListLoading}
          noItemsMessage="No answers yet."
          actionButtons={[
            {
              title: "Delete",
              icon: IconProp.Trash,
              buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
              getConfirmation: (row: ProductFeedbackListItem) => {
                return {
                  title: translator.translateText("Delete Answer") || "",
                  description: (
                    <div className="space-y-2">
                      <p>
                        {translator.translateTemplate(
                          "Are you sure you want to delete {{name}}?",
                          { name: answerName(row) },
                        )}{" "}
                        {translator.translateText(DELETE_IRREVERSIBLE_SENTENCE)}
                      </p>
                      {row.details ? (
                        <blockquote
                          className="whitespace-pre-wrap break-words border-s-2 border-gray-200 ps-3 text-sm text-gray-600"
                          data-testid="admin-feedback-delete-words"
                        >
                          <bdi>{row.details}</bdi>
                        </blockquote>
                      ) : (
                        <></>
                      )}
                    </div>
                  ),
                  submitButtonText: translator.translateText("Delete") || "",
                  submitButtonType: ButtonStyleType.DANGER,
                };
              },
              onClick: async (
                row: ProductFeedbackListItem,
                onCompleteAction: () => void,
                onError: (error: Error) => void,
              ): Promise<void> => {
                try {
                  await deleteFeedbackAnswer(row.id);
                  onCompleteAction();
                  // The list, and By Question's counts, read again.
                  triggerRefresh();
                } catch (err) {
                  onError(new Error(API.getFriendlyMessage(err)));
                }
              },
            },
          ]}
          onNavigateToPage={(newPage: number, newItemsOnPage: number) => {
            setPageNumber(newPage);
            setItemsOnPage(newItemsOnPage);
          }}
          sortBy={null}
          sortOrder={SortOrder.Descending}
          onSortChanged={() => {
            // Newest first: the only order the server lists answers in.
          }}
          onRefreshClick={triggerRefresh}
        />
      )}
    </Card>
  );

  const byQuestionPanel: ReactElement = (
    <Card
      title="By Question"
      description={
        translator.translateTemplate(
          "What people answered in the last {{days}} days. A guided setup's score runs from 1 (very hard) to 5 (very easy); the hardest setups come first.",
          {
            days: translator.formatNumber(sinceDays),
          },
        ) || ""
      }
    >
      {!isSummaryLoading && !summaryError && topics.length === 0 ? (
        <TableEmptyState
          kind={TableEmptyStateKind.Empty}
          icon={IconProp.ChatBubbleLeftRight}
          title="No answers yet"
          description="Answers appear here as people finish guided setups, rate explanations and send Give feedback."
          isCompact={true}
          dataTestId="admin-feedback-summary-empty"
        />
      ) : (
        <Table<ProductFeedbackTopicSummary>
          id="admin-feedback-summary"
          columnWidthsKey="admin-feedback-summary"
          data={topics}
          columns={summaryColumns}
          singularLabel="Question"
          pluralLabel="Questions"
          currentPageNumber={1}
          totalItemsCount={topics.length}
          itemsOnPage={Math.max(topics.length, 1)}
          disablePagination={true}
          error={summaryError}
          isLoading={isSummaryLoading}
          onNavigateToPage={() => {}}
          sortBy={null}
          sortOrder={SortOrder.Ascending}
          onSortChanged={() => {
            // The server's order: the hardest setups come first.
          }}
          onRefreshClick={triggerRefresh}
          actionButtons={[
            {
              title: "View answers",
              icon: IconProp.ArrowRight,
              buttonStyleType: ButtonStyleType.SECONDARY_LINK,
              onClick: async (
                row: ProductFeedbackTopicSummary,
                onCompleteAction: () => void,
              ): Promise<void> => {
                inspectTopicResponses(row.kind, row.topic);
                onCompleteAction();
              },
            },
          ]}
        />
      )}
    </Card>
  );

  const tabs: Array<Tab> = [
    {
      name: FeedbackTabName.Responses,
      countBadge:
        (unfilteredListCount !== null
          ? unfilteredListCount
          : metrics.totalAnswers) || undefined,
      children: responsesPanel,
    },
    {
      name: FeedbackTabName.ByQuestion,
      countBadge: topics.length || undefined,
      children: byQuestionPanel,
    },
    {
      name: FeedbackTabName.AskAi,
      countBadge: metrics.askAiTotal || undefined,
      children: (
        <FeedbackAskAiPanel
          isCloud={BILLING_ENABLED}
          isLoading={isSummaryLoading}
          error={summaryError}
          helpful={metrics.askAiHelpful}
          notHelpful={metrics.askAiNotHelpful}
          ratedDown={ratedDown}
          ratedDownDrewOn={ratedDownDrewOn}
          onRefresh={triggerRefresh}
        />
      ),
    },
    ...(!BILLING_ENABLED
      ? [
          {
            name: FeedbackTabName.DocsPages,
            countBadge: docsPages.length || undefined,
            children: (
              <FeedbackDocsPanel
                docsPages={docsPages}
                sinceDays={sinceDays}
                isLoading={isSummaryLoading}
                error={summaryError}
                isKeepingDocsFeedback={isKeepingDocsFeedback}
                onRefresh={triggerRefresh}
                onOpenSettings={() => {
                  setActiveTab(FeedbackTabName.Settings);
                }}
                onInspectPage={(docsPage: string) => {
                  inspectTopicResponses(ProductFeedbackKind.DocsPage, docsPage);
                }}
              />
            ),
          },
        ]
      : []),
    {
      name: FeedbackTabName.Settings,
      children: (
        <FeedbackSettingsPanel
          isCloud={BILLING_ENABLED}
          retentionInDays={retentionInDays}
          onAskingFeedbackChange={(isOn: boolean) => {
            setIsAskingFeedback(isOn);
          }}
          onKeepingDocsFeedbackChange={(isOn: boolean) => {
            setIsKeepingDocsFeedback(isOn);
          }}
        />
      ),
    },
  ];

  return (
    <Page
      title={FEEDBACK_PAGE_TITLE}
      description={
        BILLING_ENABLED
          ? "See what people struggled with across product flows and Ask AI."
          : "See what people struggled with across product flows, Ask AI, and docs."
      }
      headerRight={
        <div className="flex flex-wrap items-center gap-2">
          {isAskingFeedback === false ? (
            <Pill
              text="Collection paused"
              tone={PillTone.Paused}
              size={PillSize.Small}
              dataTestId="admin-feedback-paused-pill"
            />
          ) : (
            <></>
          )}
          <Button
            title="Refresh"
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            onClick={triggerRefresh}
            dataTestId="admin-feedback-refresh"
          />
        </div>
      }
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: FEEDBACK_PAGE_TITLE,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.FEEDBACK] as Route,
          ),
        },
      ]}
    >
      <FeedbackOverviewStrip
        metrics={metrics}
        sinceDays={sinceDays}
        isCloud={BILLING_ENABLED}
        isLoading={isSummaryLoading && !summary}
        isKeepingDocsFeedback={isKeepingDocsFeedback}
        activeTab={activeTab}
        quickFilter={quickFilter}
        onSelectTotalAnswers={() => {
          setQuickFilter(FeedbackQuickFilter.All);
          setPageNumber(1);
          setActiveTab(FeedbackTabName.Responses);
        }}
        onSelectNeedsAttention={() => {
          setQuickFilter(FeedbackQuickFilter.NeedsAttention);
          setPageNumber(1);
          setActiveTab(FeedbackTabName.Responses);
        }}
        onSelectAskAi={() => {
          setActiveTab(FeedbackTabName.AskAi);
        }}
        onSelectDocs={() => {
          setActiveTab(FeedbackTabName.DocsPages);
        }}
      />

      <Tabs
        label="Feedback sections"
        variant={TabsVariant.Underline}
        wrap={true}
        keepPanelsMounted={true}
        selectedTabName={activeTab}
        tabs={tabs}
        onTabChange={(tab: Tab) => {
          setActiveTab(tab.name as FeedbackTabName);
        }}
      />
    </Page>
  );
};

export default FeedbackPage;
