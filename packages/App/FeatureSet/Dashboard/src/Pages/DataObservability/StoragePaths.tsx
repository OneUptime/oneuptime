import PageComponentProps from "../PageComponentProps";
import DataObservabilityApi from "../../Components/DataObservability/DataObservabilityApi";
import WatchedTablesCost from "../../Components/DataObservability/WatchedTablesCost";
import OneUptimeDate from "Common/Types/Date";
import {
  DataObservabilityStoragePathsResponse,
  DataObservabilityStoragePathStore,
  DEFAULT_DATA_OBSERVABILITY_STORAGE_PATHS_PAGE,
} from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { readWatchedPaths } from "Common/Types/DataObservability/StoragePaths";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon from "Common/UI/Components/Icon/Icon";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pagination from "Common/UI/Components/Pagination/Pagination";
import TableEmptyState from "Common/UI/Components/Table/TableEmptyState";
import {
  CLEAR_SEARCH,
  getFilteredEmptyStateProps,
} from "Common/UI/Components/Table/TableEmptyStateBuilders";
import {
  TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME,
  TABLE_HEADER_SEARCH_CLEAR_BUTTON_CLASS_NAME,
  TableHeaderSearchSlot,
  TableHeaderToolbar,
  useTableHeaderSearchShortcut,
} from "Common/UI/Components/Table/TableHeaderControls";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * The buckets a cloud connection found, and which of their paths are watched
 * like tables (Types/DataObservability/StoragePaths): a path's newest object is
 * its last change, its objects its rows. Only names, sizes and times are read.
 * A store is Data Security's record, so this goes through Data Observability's
 * own routes, as the Databases page does.
 *
 * A project can have thousands of buckets, so the server searches and pages
 * them. A list that fits at a glance shows neither the search nor the pages.
 */

export const STORAGE_PATHS_SEARCH_TEST_ID: string =
  "data-observability-storage-paths-search";
export const STORAGE_PATHS_PAGINATION_TEST_ID: string =
  "data-observability-storage-paths-pagination";

// How many buckets fit at a glance.
const BUCKETS_AT_A_GLANCE: number = 10;

// How long typing rests before the server searches.
const SEARCH_DELAY_IN_MS: number = 350;

// What the page asks the server for.
interface Asked {
  search: string;
  page: number;
  itemsOnPage: number;
}

// What the server answered, and the search it answered.
interface Answer extends DataObservabilityStoragePathsResponse {
  search: string;
}

/*
 * The search in the card's header, as every list's: the "Search... /" pill,
 * grown into the box when it is used. Escape clears and folds it.
 */
const BucketSearch: FunctionComponent<{
  text: string;
  isOpen: boolean;
  onOpen: () => void;
  onFold: () => void;
  onChange: (text: string) => void;
  inputRef: RefObject<HTMLInputElement>;
}> = (props: {
  text: string;
  isOpen: boolean;
  onOpen: () => void;
  onFold: () => void;
  onChange: (text: string) => void;
  inputRef: RefObject<HTMLInputElement>;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <TableHeaderSearchSlot
      isOpen={props.isOpen}
      onOpen={props.onOpen}
      dataTestId={`${STORAGE_PATHS_SEARCH_TEST_ID}-slot`}
    >
      <label
        className={`flex w-full items-center gap-2 rounded-md border border-gray-300 bg-white px-3 shadow-sm ${TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME}`}
      >
        <Icon
          icon={IconProp.Search}
          className="h-4 w-4 flex-none text-gray-500"
        />
        <input
          ref={props.inputRef}
          type="search"
          data-testid={STORAGE_PATHS_SEARCH_TEST_ID}
          aria-label={translator.translateText("Search buckets")}
          placeholder={translator.translateText("Search buckets")}
          value={props.text}
          onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
            props.onChange(event.target.value);
          }}
          onBlur={() => {
            if (!props.text.trim()) {
              props.onFold();
            }
          }}
          onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>) => {
            if (event.key === "Escape") {
              props.onChange("");
              props.onFold();
              event.currentTarget.blur();
            }
          }}
          className="min-w-0 flex-1 border-0 bg-transparent p-0 text-sm leading-5 text-gray-900 placeholder-gray-400 focus:outline-none focus:ring-0 [&::-webkit-search-cancel-button]:hidden"
        />
        {props.text ? (
          <button
            type="button"
            data-testid={`${STORAGE_PATHS_SEARCH_TEST_ID}-clear`}
            aria-label={translator.translateText(CLEAR_SEARCH)}
            title={translator.translateText(CLEAR_SEARCH)}
            onMouseDown={(event: React.MouseEvent) => {
              event.preventDefault();
            }}
            onClick={() => {
              props.onChange("");
              props.inputRef.current?.focus();
            }}
            className={TABLE_HEADER_SEARCH_CLEAR_BUTTON_CLASS_NAME}
          >
            <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
          </button>
        ) : (
          <></>
        )}
      </label>
    </TableHeaderSearchSlot>
  );
};

const DataObservabilityStoragePathsPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [asked, setAsked] = useState<Asked>({
    search: "",
    page: 1,
    itemsOnPage: DEFAULT_DATA_OBSERVABILITY_STORAGE_PATHS_PAGE,
  });
  const [searchText, setSearchText] = useState<string>("");
  const [isSearchOpen, setIsSearchOpen] = useState<boolean>(false);
  const searchInputRef: RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const [answer, setAnswer] = useState<Answer | null>(null);
  // How many buckets there are, whatever is searched for.
  const [bucketCount, setBucketCount] = useState<number>(0);
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [readCount, setReadCount] = useState<number>(0);
  const [editing, setEditing] =
    useState<DataObservabilityStoragePathStore | null>(null);
  const [saveError, setSaveError] = useState<string>("");
  const [isSaving, setIsSaving] = useState<boolean>(false);

  // Cleared: at once. Typed: once typing rests. Either starts from the first page.
  useEffect(() => {
    const search: string = searchText.trim();
    const timer: ReturnType<typeof setTimeout> = setTimeout(
      (): void => {
        setAsked((current: Asked): Asked => {
          return current.search === search
            ? current
            : { ...current, search, page: 1 };
        });
      },
      search ? SEARCH_DELAY_IN_MS : 0,
    );

    return () => {
      clearTimeout(timer);
    };
  }, [searchText]);

  useEffect(() => {
    let isCurrent: boolean = true;

    setIsLoading(true);

    DataObservabilityApi.getStoragePaths({
      search: asked.search || undefined,
      skip: (asked.page - 1) * asked.itemsOnPage,
      limit: asked.itemsOnPage,
    })
      .then((found: DataObservabilityStoragePathsResponse): void => {
        if (!isCurrent) {
          return;
        }

        setAnswer({ ...found, search: asked.search });
        setError("");

        if (!asked.search) {
          setBucketCount(found.count);
        }

        // The list shrank under its page: its last page instead.
        if (found.stores.length === 0 && found.count > 0) {
          setAsked({
            ...asked,
            page: Math.ceil(found.count / asked.itemsOnPage),
          });
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      })
      .finally((): void => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [asked, readCount]);

  const readAgain: () => void = (): void => {
    setReadCount((count: number): number => {
      return count + 1;
    });
  };

  // Longer than fits at a glance: the list is searched and paged.
  const isLong: boolean = bucketCount > BUCKETS_AT_A_GLANCE;

  const openSearch: () => void = (): void => {
    setIsSearchOpen(true);
    requestAnimationFrame(() => {
      searchInputRef.current?.focus();
    });
  };

  useTableHeaderSearchShortcut(isLong, openSearch);

  const foldSearch: () => void = (): void => {
    setIsSearchOpen(false);
  };

  if (error) {
    return <ErrorMessage message={error} onRefreshClick={readAgain} />;
  }

  if (!answer) {
    return <PageSkeleton />;
  }

  const isSearchExpanded: boolean =
    isSearchOpen || searchText.trim().length > 0;

  return (
    <>
      <Card
        title="Storage Paths"
        description="Name the paths of a bucket that matter, and each is watched like a table: late, shrinking or empty, it alerts. Only names, sizes and times are read, never an object."
        headerLayout={isLong ? "toolbar" : undefined}
        buttons={
          isLong
            ? [
                <TableHeaderToolbar
                  key="data-observability-storage-paths-toolbar"
                  dataTestId="data-observability-storage-paths-toolbar"
                  isSearchOpen={isSearchExpanded}
                  search={
                    <BucketSearch
                      text={searchText}
                      isOpen={isSearchExpanded}
                      onOpen={openSearch}
                      onFold={foldSearch}
                      onChange={setSearchText}
                      inputRef={searchInputRef}
                    />
                  }
                />,
              ]
            : undefined
        }
      >
        <div
          className={`space-y-4 ${isLoading ? "opacity-60 transition-opacity" : ""}`}
          aria-busy={isLoading}
        >
          <WatchedTablesCost />
          {answer.stores.length === 0 && answer.search ? (
            <TableEmptyState
              {...getFilteredEmptyStateProps({
                title: "No bucket matches your search.",
                clearTitle: CLEAR_SEARCH,
                onClear: () => {
                  setSearchText("");
                  foldSearch();
                },
              })}
              dataTestId="data-observability-storage-paths-no-match"
            />
          ) : answer.stores.length === 0 ? (
            <p className="text-sm text-gray-500">
              {translator.translateText(
                "No bucket found yet. Connect a cloud account, and its buckets show up here within a day.",
              )}
            </p>
          ) : (
            <ul className="divide-y divide-gray-100">
              {answer.stores.map(
                (store: DataObservabilityStoragePathStore): ReactElement => {
                  const paths: Array<string> = readWatchedPaths(
                    store.watchedPaths,
                  );

                  return (
                    <li
                      key={store.dataStoreId}
                      className="flex flex-col gap-2 py-3 md:flex-row md:items-center md:justify-between"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="truncate font-medium text-gray-900">
                          {store.name}
                        </div>
                        <div className="text-xs text-gray-500">
                          {store.kind}
                          {store.collectedAt
                            ? ` · ${translator.translateTemplate(
                                "Last collected {{time}}",
                                {
                                  time: OneUptimeDate.fromNow(
                                    OneUptimeDate.fromString(store.collectedAt),
                                  ),
                                },
                              )}`
                            : ""}
                        </div>
                        {paths.length > 0 ? (
                          <div className="flex flex-wrap gap-1">
                            {paths.map((path: string): ReactElement => {
                              return (
                                <code
                                  key={path}
                                  className="rounded bg-gray-100 px-1.5 py-0.5 text-xs text-gray-700"
                                >
                                  {path}
                                </code>
                              );
                            })}
                          </div>
                        ) : (
                          <div className="text-xs text-gray-500">
                            {translator.translateText("No paths watched")}
                          </div>
                        )}
                        {store.message ? (
                          <p
                            className={`whitespace-pre-line text-xs ${
                              store.status === "Failed"
                                ? "text-red-600"
                                : "text-amber-700"
                            }`}
                          >
                            {store.message}
                          </p>
                        ) : (
                          <></>
                        )}
                      </div>
                      <div className="shrink-0">
                        <Button
                          title="Edit Paths"
                          buttonStyle={ButtonStyleType.NORMAL}
                          icon={IconProp.Edit}
                          onClick={() => {
                            setSaveError("");
                            setEditing(store);
                          }}
                        />
                      </div>
                    </li>
                  );
                },
              )}
            </ul>
          )}
          {isLong && answer.count > 0 ? (
            <Pagination
              currentPageNumber={asked.page}
              totalItemsCount={answer.count}
              itemsOnPage={asked.itemsOnPage}
              itemsOnCurrentPage={answer.stores.length}
              onNavigateToPage={(page: number, itemsOnPage: number) => {
                setAsked({ ...asked, page, itemsOnPage });
              }}
              isLoading={isLoading}
              isError={false}
              singularLabel="Bucket"
              pluralLabel="Buckets"
              dataTestId={STORAGE_PATHS_PAGINATION_TEST_ID}
            />
          ) : (
            <></>
          )}
        </div>
      </Card>

      {editing ? (
        <BasicFormModal<JSONObject>
          title={editing.name}
          description="One path per line. On an Azure storage account, start each with its container's name."
          name="Data Observability > Storage Paths"
          submitButtonText="Save"
          isSubmitting={isSaving}
          error={saveError || undefined}
          onClose={() => {
            setEditing(null);
          }}
          formProps={{
            name: "Storage Paths",
            initialValues: { watchedPaths: editing.watchedPaths },
            fields: [
              {
                field: { watchedPaths: true },
                title: "Watched Paths",
                placeholder: "exports/orders/\nevents/2026/",
                fieldType: FormFieldSchemaType.LongText,
                required: false,
              },
            ],
          }}
          onSubmit={async (values: FormValues<JSONObject>) => {
            setSaveError("");
            setIsSaving(true);

            try {
              await DataObservabilityApi.saveStoragePaths(
                new ObjectID(editing.dataStoreId),
                String(values["watchedPaths"] || ""),
              );
              setEditing(null);
              readAgain();
            } catch (err) {
              setSaveError(API.getFriendlyMessage(err));
            }

            setIsSaving(false);
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default DataObservabilityStoragePathsPage;
