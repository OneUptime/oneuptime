import PageComponentProps from "../PageComponentProps";
import AttentionItemList from "../../Components/DataObservability/AttentionItemList";
import DataObservabilityApi from "../../Components/DataObservability/DataObservabilityApi";
import {
  IssuesChange,
  canChangeIssue,
  getIssueId,
  getIssueName,
  getIssuesBulkActions,
} from "../../Components/DataObservability/IssueActions";
import {
  ANY_ALERT_FILTER,
  DATA_OBSERVABILITY_ISSUES_LIST_ID,
  hasIssuesFilter,
  ISSUE_ALERT_CHOICES,
  ISSUE_KIND_CHOICES,
  ISSUE_PLURAL_LABEL,
  ISSUE_SINGULAR_LABEL,
  IssueChoice,
  ISSUES_WERE_DISMISSED,
  IssuesFilter,
  readIssuesFilter,
  SHOW_DISMISSED,
  toIssuesFilterState,
  toIssuesRequest,
} from "../../Components/DataObservability/IssuesCopy";
import { isStoreWaitingForFirstRead } from "../../Components/DataObservability/StoreStatusPill";
import {
  DataAttentionItem,
  DataAttentionKind,
} from "Common/Types/DataObservability/DataObservabilityAttention";
import {
  DATA_OBSERVABILITY_NO_OWNER_FILTER,
  DataObservabilityIssueAlertFilter,
  DataObservabilityIssueOwner,
  DataObservabilityIssuesResponse,
  DataObservabilityStoreSummary,
  DEFAULT_DATA_OBSERVABILITY_ISSUES_PAGE,
} from "Common/Types/DataObservability/DataObservabilityApiTypes";
import IconProp from "Common/Types/Icon/IconProp";
import {
  EveryMatch,
  MatchingPage,
  readEveryMatch,
} from "Common/UI/Components/BulkUpdate/BulkSelectAll";
import ListBulkHeader from "Common/UI/Components/BulkUpdate/ListBulkHeader";
import useListSelection, {
  ListBulkActions,
  ListSelectionState,
} from "Common/UI/Components/BulkUpdate/useListSelection";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FilterButtons from "Common/UI/Components/FilterButtons/FilterButtons";
import Pagination from "Common/UI/Components/Pagination/Pagination";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import {
  getFilteredEmptyStateProps,
  getLoadErrorStateProps,
} from "Common/UI/Components/Table/TableEmptyStateBuilders";
import { getTableHeaderButtons } from "Common/UI/Components/Table/TableHeaderControls";
import ViewSwitch from "Common/UI/Components/ViewSwitch/ViewSwitch";
import API from "Common/UI/Utils/API/API";
import TableFilterUrlState from "Common/UI/Utils/TableFilterUrlState";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * EVERYTHING THAT NEEDS SOMEONE, FILTERED (#6549).
 *
 * The Overview's Needs Attention shows the most urgent; this lists every
 * one, worst first, a page at a time, each drawn as the Overview draws it
 * (AttentionItemList). Filtered on the server (DataObservabilityIssues) by
 * what kind of thing is wrong, which database, who owns it - or No owner -
 * and whether anyone was told, the filters kept in the address so Back and a
 * shared link open the same list. It opens on everything, and empty says
 * what was looked at and found well, as the Overview does.
 *
 * What nobody needs to act on is dismissed (#14495): one from its row, the
 * ticked ones or every one that matches from Bulk Actions (IssueActions).
 * Once something is, the card's header leads to the dismissed ones, which
 * are filtered, ticked and restored the same way.
 */

export const ISSUES_PAGE_TEST_ID: string = "data-observability-issues";
export const ISSUES_FILTERS_TEST_ID: string =
  "data-observability-issues-filters";
export const ISSUES_VIEW_TEST_ID: string = "data-observability-issues-view";
export const ISSUES_BULK_TEST_ID: string = "data-observability-issues-bulk";
export const ISSUES_SELECT_PAGE_TEST_ID: string =
  "data-observability-issues-select-page";

enum IssuesView {
  NeedsAttention = "needs-attention",
  Dismissed = "dismissed",
}

/*
 * The line over the rows, whose wash it shares the width of: one height with
 * and without rows ticked.
 */
const BULK_HEADER_CLASS_NAME: string =
  "-mx-3 flex min-h-[2.75rem] items-center gap-3 border-b border-gray-100 px-3 py-1.5";

/*
 * The three pickers. From xl up they share the alert buttons' line, 11 to
 * 16rem each, and go under the buttons where a language's words leave them
 * less. Their row asks for that room: a row that may shrink to nothing always
 * fits the line, and lay over the last button.
 */
const PICKERS_CLASS_NAME: string =
  "flex min-w-0 flex-col gap-2 sm:flex-row sm:flex-wrap xl:min-w-[34rem] xl:max-w-[49rem] xl:flex-1 xl:flex-nowrap";

const PICKER_CLASS_NAME: string = "sm:min-w-[11rem] sm:flex-1";

// What is on screen, and what was asked for to get it.
interface ShownIssues {
  answer: DataObservabilityIssuesResponse;
  filter: IssuesFilter;
}

const DataObservabilityIssuesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [filter, setFilter] = useState<IssuesFilter>(() => {
    return readIssuesFilter(
      TableFilterUrlState.read(DATA_OBSERVABILITY_ISSUES_LIST_ID, "filter"),
    );
  });
  const [page, setPage] = useState<number>(1);
  const [itemsOnPage, setItemsOnPage] = useState<number>(
    DEFAULT_DATA_OBSERVABILITY_ISSUES_PAGE,
  );
  const [shown, setShown] = useState<ShownIssues | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [readCount, setReadCount] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      setIsLoading(true);

      try {
        const result: DataObservabilityIssuesResponse =
          await DataObservabilityApi.getIssues(
            toIssuesRequest({ filter, page, itemsOnPage }),
          );

        // Its last rows were dismissed: the page before it is the last now.
        if (
          isCurrent &&
          page > 1 &&
          result.items.length === 0 &&
          result.count > 0
        ) {
          setPage(Math.ceil(result.count / itemsOnPage));
          return;
        }

        if (isCurrent) {
          setShown({ answer: result, filter: filter });
          setError("");
        }
      } catch (err) {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      }

      if (isCurrent) {
        setIsLoading(false);
      }
    };

    void load();

    return () => {
      isCurrent = false;
    };
  }, [JSON.stringify(filter), page, itemsOnPage, readCount]);

  const applyFilter: (next: IssuesFilter) => void = (
    next: IssuesFilter,
  ): void => {
    setFilter(next);
    setPage(1);
    TableFilterUrlState.write(
      DATA_OBSERVABILITY_ISSUES_LIST_ID,
      "filter",
      toIssuesFilterState(next),
    );
  };

  const readAgain: () => void = (): void => {
    setReadCount((count: number): number => {
      return count + 1;
    });
  };

  const answer: DataObservabilityIssuesResponse | undefined = shown?.answer;
  const isDismissedShown: boolean = Boolean(shown?.filter.isDismissed);

  const selectable: Array<DataAttentionItem> =
    useMemo((): Array<DataAttentionItem> => {
      return (answer?.items || []).filter(canChangeIssue);
    }, [answer]);

  const bulk: ListBulkActions<DataAttentionItem> = {
    buttons: getIssuesBulkActions(
      isDismissedShown ? IssuesChange.Restore : IssuesChange.Dismiss,
    ),
    singularLabel: ISSUE_SINGULAR_LABEL,
    pluralLabel: ISSUE_PLURAL_LABEL,
    getItemId: getIssueId,
    itemToString: (item: DataAttentionItem): string => {
      return getIssueName(item, translator);
    },
    onActionEnd: readAgain,
    selectAllMatching: {
      matchKey: JSON.stringify(filter),
      read: async (options: {
        isSuperseded: () => boolean;
      }): Promise<EveryMatch<DataAttentionItem> | null> => {
        return await readEveryMatch<DataAttentionItem>({
          readPage: async (part: {
            skip: number;
            limit: number;
          }): Promise<MatchingPage<DataAttentionItem>> => {
            const result: DataObservabilityIssuesResponse =
              await DataObservabilityApi.getIssues({
                ...toIssuesRequest({
                  filter,
                  page: 1,
                  itemsOnPage: part.limit,
                }),
                skip: part.skip,
              });

            return { data: result.items, count: result.count };
          },
          getItemId: getIssueId,
          isSuperseded: options.isSuperseded,
        });
      },
    },
  };
  const selection: ListSelectionState<DataAttentionItem> = useListSelection({
    items: selectable,
    bulk: bulk,
  });
  const isBulkOffered: boolean =
    selectable.length > 0 && bulk.buttons.length > 0;

  const stores: Array<DataObservabilityStoreSummary> = answer?.stores || [];
  const owners: Array<DataObservabilityIssueOwner> = answer?.owners || [];

  const kindOptions: Array<DropdownOption> = ISSUE_KIND_CHOICES.map(
    (choice: IssueChoice): DropdownOption => {
      return { value: choice.value, label: choice.label };
    },
  );
  const storeOptions: Array<DropdownOption> = stores.map(
    (store: DataObservabilityStoreSummary): DropdownOption => {
      return {
        value: store.dataStoreId,
        label: store.name,
        isUserContent: true,
      };
    },
  );
  const ownerOptions: Array<DropdownOption> = [
    { value: DATA_OBSERVABILITY_NO_OWNER_FILTER, label: "No owner" },
    ...owners.map((owner: DataObservabilityIssueOwner): DropdownOption => {
      return { value: owner.key, label: owner.name, isUserContent: true };
    }),
  ];

  const renderPicker: (data: {
    options: Array<DropdownOption>;
    picked: string | undefined;
    placeholder: string;
    ariaLabel: string;
    testId: string;
    onPick: (value: string | undefined) => void;
  }) => ReactElement = (data: {
    options: Array<DropdownOption>;
    picked: string | undefined;
    placeholder: string;
    ariaLabel: string;
    testId: string;
    onPick: (value: string | undefined) => void;
  }): ReactElement => {
    return (
      <div className={PICKER_CLASS_NAME}>
        <Dropdown
          options={data.options}
          value={data.options.find((option: DropdownOption): boolean => {
            return option.value === data.picked;
          })}
          placeholder={data.placeholder}
          ariaLabel={data.ariaLabel}
          dataTestId={data.testId}
          isClearable={true}
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            data.onPick(value ? String(value) : undefined);
          }}
        />
      </div>
    );
  };

  const cardButtons: Array<CardButtonSchema> = [
    {
      title: "Refresh",
      buttonStyle: ButtonStyleType.ICON,
      icon: IconProp.Refresh,
      onClick: readAgain,
    },
  ];

  const showView: (isDismissed: boolean) => void = (
    isDismissed: boolean,
  ): void => {
    applyFilter({ ...filter, isDismissed: isDismissed || undefined });
  };

  const renderEmpty: (empty: ShownIssues) => ReactElement = (
    empty: ShownIssues,
  ): ReactElement => {
    if (hasIssuesFilter(empty.filter)) {
      return (
        <TableEmptyState
          {...getFilteredEmptyStateProps({
            title: "No issue matches these filters",
            description: empty.filter.isDismissed
              ? "Try another kind, database or owner, or clear the filters to see everything that was dismissed."
              : "Try another kind, database or owner, or clear the filters to see everything that needs someone.",
            onClear: () => {
              applyFilter({ isDismissed: filter.isDismissed });
            },
          })}
          icon={IconProp.Filter}
          dataTestId="data-observability-issues-empty-filtered"
        />
      );
    }

    if (empty.filter.isDismissed) {
      return (
        <TableEmptyState
          kind={TableEmptyStateKind.Empty}
          icon={IconProp.EyeSlash}
          title="No dismissed issues"
          description="Issues you dismiss are listed here while the same problem goes on, with who dismissed them and when. You can restore any of them."
          dataTestId="data-observability-issues-empty-dismissed"
        />
      );
    }

    if (empty.answer.dismissedCount > 0) {
      return (
        <TableEmptyState
          kind={TableEmptyStateKind.Empty}
          icon={IconProp.EyeSlash}
          title="Nothing else needs attention right now"
          description={translator.translatePlural(
            ISSUES_WERE_DISMISSED,
            empty.answer.dismissedCount,
          )}
          actions={[
            {
              title: SHOW_DISMISSED,
              onClick: () => {
                showView(true);
              },
            },
          ]}
          dataTestId="data-observability-issues-empty-but-dismissed"
        />
      );
    }

    // As the Overview says it: what was looked at, and found well.
    return (
      <TableEmptyState
        kind={TableEmptyStateKind.AllClear}
        title="Nothing needs attention right now"
        description={
          stores.some(isStoreWaitingForFirstRead)
            ? "A database just connected is read for the first time within a few minutes, and its tables are watched from then on."
            : "Every database was read, no pipeline run failed, no check is failing, and every table is changing as often as it usually does."
        }
        dataTestId="data-observability-issues-empty"
      />
    );
  };

  const renderList: () => ReactElement = (): ReactElement => {
    if (!shown || !answer) {
      return <></>;
    }

    // Kept while a run goes on, or shows its result, over rows that left.
    const bulkHeader: ReactElement =
      isBulkOffered || selection.isActionRunning ? (
        <ListBulkHeader<DataAttentionItem>
          bulk={bulk}
          selection={selection}
          matchingCount={answer.count}
          className={BULK_HEADER_CLASS_NAME}
          testIds={{
            line: ISSUES_BULK_TEST_ID,
            pageBox: ISSUES_SELECT_PAGE_TEST_ID,
            pageBoxWords: `${ISSUES_SELECT_PAGE_TEST_ID}-words`,
          }}
        />
      ) : (
        <></>
      );

    if (answer.items.length === 0) {
      return (
        <>
          {bulkHeader}
          {renderEmpty(shown)}
        </>
      );
    }

    return (
      <>
        {bulkHeader}
        <AttentionItemList
          items={answer.items}
          stores={stores}
          onChanged={readAgain}
          bulk={
            isBulkOffered ? { actions: bulk, selection: selection } : undefined
          }
        />
        <Pagination
          currentPageNumber={page}
          totalItemsCount={answer.count}
          itemsOnPage={itemsOnPage}
          itemsOnCurrentPage={answer.items.length}
          onNavigateToPage={(pageNumber: number, pageSize: number) => {
            setPage(pageNumber);
            setItemsOnPage(pageSize);
          }}
          isLoading={isLoading}
          isError={Boolean(error)}
          singularLabel={ISSUE_SINGULAR_LABEL}
          pluralLabel={ISSUE_PLURAL_LABEL}
          dataTestId="data-observability-issues-pagination"
        />
      </>
    );
  };

  return (
    <div data-testid={ISSUES_PAGE_TEST_ID}>
      <Card
        title="Issues"
        description={
          filter.isDismissed
            ? "Hidden for everyone in this project while the same problem goes on. If one is fixed and comes back, it is listed again."
            : "Everything that needs someone now, worst first: what failed, then what is late. Filter by kind, database, owner, or whether anyone was told."
        }
        rightElement={
          filter.isDismissed || (answer && answer.dismissedCount > 0) ? (
            <ViewSwitch<IssuesView>
              options={[
                {
                  value: IssuesView.NeedsAttention,
                  label: "Needs Attention",
                },
                {
                  value: IssuesView.Dismissed,
                  label: "Dismissed",
                  count: answer?.dismissedCount,
                },
              ]}
              value={
                filter.isDismissed
                  ? IssuesView.Dismissed
                  : IssuesView.NeedsAttention
              }
              onChange={(view: IssuesView) => {
                showView(view === IssuesView.Dismissed);
              }}
              ariaLabel={translationKey("Which issues to show")}
              dataTestId={ISSUES_VIEW_TEST_ID}
            />
          ) : undefined
        }
        buttons={getTableHeaderButtons(cardButtons)}
        headerLayout="toolbar"
      >
        {!answer && isLoading ? <TableSkeleton /> : <></>}

        {!answer && !isLoading && error ? (
          <TableEmptyState
            {...getLoadErrorStateProps({
              pluralLabel: ISSUE_PLURAL_LABEL,
              error: error,
              onRetry: readAgain,
              translate: (text: string): string => {
                return translator.translateText(text) || text;
              },
              translator: translator,
            })}
            dataTestId="data-observability-issues-error"
          />
        ) : (
          <></>
        )}

        {answer ? (
          <div
            className={isLoading ? "opacity-60 transition-opacity" : ""}
            aria-busy={isLoading}
          >
            <div
              className="mb-4 flex flex-col gap-3 xl:flex-row xl:flex-wrap xl:items-center xl:justify-between"
              data-testid={ISSUES_FILTERS_TEST_ID}
            >
              <FilterButtons
                options={ISSUE_ALERT_CHOICES.map((choice: IssueChoice) => {
                  return { value: choice.value, label: choice.label };
                })}
                selectedValue={filter.alert || ANY_ALERT_FILTER}
                ariaLabel="Alert"
                dataTestId="data-observability-issues-alert"
                onSelect={(value: string) => {
                  applyFilter({
                    ...filter,
                    alert:
                      value === ANY_ALERT_FILTER
                        ? undefined
                        : (value as DataObservabilityIssueAlertFilter),
                  });
                }}
                className="flex-wrap xl:flex-shrink-0 xl:flex-nowrap"
              />
              <div className={PICKERS_CLASS_NAME}>
                {renderPicker({
                  options: kindOptions,
                  picked: filter.kind,
                  placeholder: "All kinds",
                  ariaLabel: "Kind",
                  testId: "data-observability-issues-kind",
                  onPick: (value: string | undefined) => {
                    applyFilter({
                      ...filter,
                      kind: value as DataAttentionKind | undefined,
                    });
                  },
                })}
                {renderPicker({
                  options: storeOptions,
                  picked: filter.dataStoreId,
                  placeholder: "All databases",
                  ariaLabel: "Database",
                  testId: "data-observability-issues-database",
                  onPick: (value: string | undefined) => {
                    applyFilter({ ...filter, dataStoreId: value });
                  },
                })}
                {renderPicker({
                  options: ownerOptions,
                  picked: filter.owner,
                  placeholder: "Anyone",
                  ariaLabel: "Owner",
                  testId: "data-observability-issues-owner",
                  onPick: (value: string | undefined) => {
                    applyFilter({ ...filter, owner: value });
                  },
                })}
              </div>
            </div>

            {renderList()}
          </div>
        ) : (
          <></>
        )}
      </Card>
    </div>
  );
};

export default DataObservabilityIssuesPage;
