import AgentVersion from "../AgentVersion/AgentVersion";
import AppLink from "../AppLink/AppLink";
import ProbeVersionElement from "../Probe/ProbeVersion";
import RelativeTimeCell from "../SecurityEvents/RelativeTimeCell";
import { FleetLoadResult, loadProjectFleet } from "./FleetDataLoader";
import FleetShow from "./FleetShow";
import FleetTroubleshootModal from "./FleetTroubleshootModal";
import {
  DEFAULT_FLEET_SORT,
  FLEET_CONSOLE_COPY,
  FLEET_KINDS,
  FLEET_STATUS_LABELS,
  FLEET_STATUS_TONES,
  FleetCounts,
  FleetItem,
  FleetKind,
  FleetSortColumn,
  canFleetItemUpgrade,
  doesFleetItemNeedAttention,
  filterFleetItems,
  getFleetCounts,
  getFleetKinds,
  getFleetShowOptions,
  matchFleetItems,
  sortFleetItems,
} from "./FleetTypes";
import {
  FleetView,
  getDefaultFleetView,
  readFleetView,
  toFleetUrlParams,
} from "./FleetUrlState";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ProductKey from "Common/Types/Product/ProductKey";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
import { formatList } from "Common/Types/Translator";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import BreakableName from "Common/UI/Components/BreakableName/BreakableName";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FilterButtons from "Common/UI/Components/FilterButtons/FilterButtons";
import Icon from "Common/UI/Components/Icon/Icon";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import Table from "Common/UI/Components/Table/Table";
import {
  TableEmptyStateKind,
  TableEmptyStateProps,
} from "Common/UI/Components/Table/TableEmptyState";
import {
  CLEAR_FILTERS,
  CLEAR_SEARCH,
  CLEAR_SEARCH_AND_FILTERS,
  getFilteredEmptyStateProps,
} from "Common/UI/Components/Table/TableEmptyStateBuilders";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import {
  TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME,
  TABLE_HEADER_SEARCH_CLEAR_BUTTON_CLASS_NAME,
  TableHeaderSearchSlot,
  TableHeaderToolbar,
  renderTableHeaderMainAndMore,
  renderTableHeaderMoreMenu,
  useTableHeaderSearchShortcut,
} from "Common/UI/Components/Table/TableHeaderControls";
import Columns from "Common/UI/Components/Table/Types/Columns";
import FieldType from "Common/UI/Components/Types/FieldType";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export const FLEET_AUTO_REFRESH_INTERVAL_MS: number = 30_000;

const FLEET_ITEMS_ON_PAGE: number = 25;

/*
 * INVENTORY > FLEET (#11670, #11262): every agent, probe, Runner and
 * connection of the project in one list, what needs someone first.
 *
 * The whole fleet is read, whatever its size, and filtered, sorted and
 * counted here; the shared table draws a page of it at a time.
 */
const FleetConsoleView: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const products: ProjectProductsState = useProjectProducts();
  const projectIdString: string | null =
    ProjectUtil.getCurrentProjectId()?.toString() || null;

  const offProducts: Array<ProductKey> = useMemo(() => {
    return getOffProducts(products.answer.offOnServer || {});
  }, [products.answer.offOnServer]);
  const offProductsKey: string = offProducts.join(",");

  const [items, setItems] = useState<Array<FleetItem>>([]);
  const [failed, setFailed] = useState<Array<string>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [autoRefreshEnabled, setAutoRefreshEnabled] = useState<boolean>(false);
  const [view, setView] = useState<FleetView>((): FleetView => {
    return readFleetView((name: string): string | null => {
      return Navigation.getQueryStringByName(name);
    });
  });
  const [itemsOnPage, setItemsOnPage] = useState<number>(FLEET_ITEMS_ON_PAGE);
  const [isSearchOpen, setIsSearchOpen] = useState<boolean>(false);
  const [activeModal, setActiveModal] = useState<{
    item: FleetItem;
    mode: "upgrade" | "troubleshoot";
  } | null>(null);
  const searchInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  // The read the page is waiting for: an older one's answer is dropped.
  const readSequence: React.MutableRefObject<number> = useRef<number>(0);

  const translate: (text: string) => string = useCallback(
    (text: string): string => {
      return translator.translateText(text) || text;
    },
    [translator],
  );

  // ---- Reading the fleet.

  const fetchFleet: (silent?: boolean) => Promise<void> = useCallback(
    async (silent: boolean = false): Promise<void> => {
      if (!projectIdString) {
        setIsLoading(false);
        return;
      }

      const sequence: number = ++readSequence.current;

      if (silent) {
        setIsRefreshing(true);
      } else {
        setIsLoading(true);
      }

      // A kind of record that fails is named in the answer: this never throws.
      const result: FleetLoadResult = await loadProjectFleet({
        projectId: new ObjectID(projectIdString),
        offProducts: offProducts,
      });

      if (readSequence.current !== sequence) {
        return;
      }

      // A refresh that got nothing at all leaves what is there.
      if (!silent || !result.error) {
        setItems(result.items);
      }
      setFailed(result.failed);
      setError(result.error);
      setIsLoading(false);
      setIsRefreshing(false);
    },
    [projectIdString, offProductsKey],
  );

  useEffect(() => {
    void fetchFleet(false);
  }, [fetchFleet]);

  /*
   * Auto-refresh reads the fleet again, quietly, every 30 seconds while it
   * is on, paused while the tab is hidden (#12692): one read on coming back
   * once 30 seconds have passed, and none while the last one is still out.
   */
  useVisibilityAwareInterval(
    (): Promise<void> => {
      return fetchFleet(true);
    },
    autoRefreshEnabled ? FLEET_AUTO_REFRESH_INTERVAL_MS : null,
  );

  // ---- What is shown of it, which the address keeps.

  useEffect(() => {
    Navigation.setQueryString(toFleetUrlParams(view));
  }, [view]);

  // A narrower or wider list starts at its first page.
  const changeView: (change: Partial<FleetView>) => void = (
    change: Partial<FleetView>,
  ): void => {
    setView((current: FleetView): FleetView => {
      return { ...current, page: 1, ...change };
    });
  };

  // What the counts count: everything the type and the search leave.
  const matchingItems: Array<FleetItem> = useMemo(() => {
    return matchFleetItems(items, view, translate);
  }, [items, view.kind, view.search, translate]);

  const counts: FleetCounts = useMemo(() => {
    return getFleetCounts(matchingItems);
  }, [matchingItems]);

  const shownItems: Array<FleetItem> = useMemo(() => {
    return sortFleetItems(
      filterFleetItems(
        matchingItems,
        { show: view.show, kind: null, search: "" },
        translate,
      ),
      view.sort,
      translate,
    );
  }, [matchingItems, view.show, view.sort, translate]);

  const kindOptions: Array<DropdownOption> = useMemo(() => {
    return getFleetKinds(items, view.kind, translate).map(
      (kind: FleetKind): DropdownOption => {
        return { value: kind, label: FLEET_KINDS[kind].label };
      },
    );
  }, [items, view.kind, translate]);

  /*
   * The fleet can shrink under the reader, and an address can name a page
   * there is not: the last page there is, then.
   */
  const lastPage: number = Math.max(
    1,
    Math.ceil(shownItems.length / itemsOnPage),
  );
  const page: number = Math.min(view.page, lastPage);

  const hasItems: boolean = items.length > 0;
  const isSearching: boolean = view.search.trim().length > 0;
  const isEmptyFleet: boolean = !isLoading && !hasItems && failed.length === 0;

  // Which kinds are missing; when it is all of them, why.
  const loadError: string =
    error ||
    (failed.length > 0
      ? translator.translateTemplate(FLEET_CONSOLE_COPY.loadError, {
          kinds: formatList(failed.map(translate), translator),
        })
      : "");

  // ---- The header: the search, Connect Data Sources, and the rest in the ⋯.

  const openSearch: () => void = (): void => {
    setIsSearchOpen(true);
    requestAnimationFrame(() => {
      searchInputRef.current?.focus();
    });
  };

  useTableHeaderSearchShortcut(hasItems, openSearch);

  const isSearchExpanded: boolean = isSearchOpen || isSearching;

  const goTo: (pageMap: PageMap) => void = (pageMap: PageMap): void => {
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[pageMap] as Route),
    );
  };

  const connectButton: CardButtonSchema = {
    title: FLEET_CONSOLE_COPY.connectButton,
    icon: IconProp.Add,
    buttonStyle: ButtonStyleType.PRIMARY,
    onClick: () => {
      goTo(PageMap.HOME_CONNECT);
    },
  };

  const moreMenu: ReactElement | null = renderTableHeaderMoreMenu(
    [
      ...(offProducts.includes(ProductKey.Monitors)
        ? []
        : [
            {
              title: FLEET_CONSOLE_COPY.manageProbes,
              icon: IconProp.Signal,
              onClick: () => {
                goTo(PageMap.MONITORS_SETTINGS_PROBES);
              },
            },
          ]),
      ...(offProducts.includes(ProductKey.Runbooks)
        ? []
        : [
            {
              title: FLEET_CONSOLE_COPY.manageRunners,
              icon: IconProp.Terminal,
              onClick: () => {
                goTo(PageMap.RUNBOOKS_RUNNERS);
              },
            },
          ]),
    ],
    {
      dataTestId: "fleet-more",
      sections: hasItems
        ? [
            <MoreMenuItem
              key="refresh"
              text={FLEET_CONSOLE_COPY.refreshButton}
              icon={IconProp.Refresh}
              isDisabled={isRefreshing}
              dataTestId="fleet-refresh-button"
              onClick={() => {
                void fetchFleet(true);
              }}
            />,
            <MoreMenuItem
              key="auto-refresh"
              text={FLEET_CONSOLE_COPY.autoRefreshLabel}
              icon={autoRefreshEnabled ? IconProp.Check : undefined}
              isIconSpaceReserved={true}
              isChecked={autoRefreshEnabled}
              isCheckbox={true}
              dataTestId="fleet-auto-refresh-toggle"
              onClick={() => {
                setAutoRefreshEnabled(!autoRefreshEnabled);
              }}
            />,
          ]
        : [],
    },
  );

  const headerToolbar: ReactElement = (
    <TableHeaderToolbar
      key="fleet-toolbar"
      dataTestId="fleet-toolbar"
      isSearchOpen={hasItems && isSearchExpanded}
      search={
        hasItems ? (
          <TableHeaderSearchSlot
            isOpen={isSearchExpanded}
            onOpen={openSearch}
            dataTestId="fleet-search-slot"
          >
            <label
              className={`flex w-full items-center gap-2 rounded-md border border-gray-300 bg-white px-3 shadow-sm ${TABLE_HEADER_CONTROL_HEIGHT_CLASS_NAME}`}
            >
              <Icon
                icon={IconProp.Search}
                className="h-4 w-4 flex-none text-gray-500"
              />
              <input
                ref={searchInputRef}
                type="search"
                data-testid="fleet-search-input"
                aria-label={translate(FLEET_CONSOLE_COPY.searchPlaceholder)}
                placeholder={translate(FLEET_CONSOLE_COPY.searchPlaceholder)}
                value={view.search}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  changeView({ search: event.target.value });
                }}
                onBlur={() => {
                  if (!isSearching) {
                    setIsSearchOpen(false);
                  }
                }}
                onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>) => {
                  if (event.key === "Escape") {
                    changeView({ search: "" });
                    setIsSearchOpen(false);
                    event.currentTarget.blur();
                  }
                }}
                className="min-w-0 flex-1 border-0 bg-transparent p-0 text-sm leading-5 text-gray-900 placeholder-gray-400 focus:outline-none focus:ring-0 [&::-webkit-search-cancel-button]:hidden"
              />
              {view.search ? (
                <button
                  type="button"
                  data-testid="fleet-search-clear"
                  aria-label={translate(CLEAR_SEARCH)}
                  title={translate(CLEAR_SEARCH)}
                  onMouseDown={(event: React.MouseEvent) => {
                    event.preventDefault();
                  }}
                  onClick={() => {
                    changeView({ search: "" });
                    searchInputRef.current?.focus();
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
        ) : undefined
      }
    >
      {/* An empty fleet's list says it, with the same button. */}
      {renderTableHeaderMainAndMore(
        isEmptyFleet ? null : connectButton,
        moreMenu,
      )}
    </TableHeaderToolbar>
  );

  // ---- What a list without rows says.

  const getEmptyState: () => TableEmptyStateProps =
    (): TableEmptyStateProps => {
      if (isEmptyFleet) {
        return {
          kind: TableEmptyStateKind.Empty,
          icon: IconProp.Signal,
          title: FLEET_CONSOLE_COPY.emptyTitle,
          description: FLEET_CONSOLE_COPY.emptyDescription,
          actions: [
            {
              title: FLEET_CONSOLE_COPY.connectButton,
              icon: IconProp.Add,
              onClick: connectButton.onClick,
              dataTestId: "fleet-empty-connect-button",
            },
          ],
          dataTestId: "fleet-empty-state",
        };
      }

      // Nothing is wrong, or old, in the whole fleet: that is good news.
      if (!isSearching && !view.kind) {
        if (view.show === FleetShow.NeedsAttention) {
          return {
            kind: TableEmptyStateKind.AllClear,
            title: FLEET_CONSOLE_COPY.allClearTitle,
            description: FLEET_CONSOLE_COPY.allClearDescription,
            dataTestId: "fleet-all-clear",
          };
        }

        if (view.show === FleetShow.UpdateAvailable) {
          return {
            kind: TableEmptyStateKind.AllClear,
            title: FLEET_CONSOLE_COPY.allUpToDateTitle,
            description: FLEET_CONSOLE_COPY.allUpToDateDescription,
            dataTestId: "fleet-all-up-to-date",
          };
        }
      }

      const isFiltered: boolean =
        Boolean(view.kind) || view.show !== FleetShow.All;

      return {
        ...getFilteredEmptyStateProps({
          title: FLEET_CONSOLE_COPY.filteredEmptyTitle,
          description: FLEET_CONSOLE_COPY.filteredEmptyDescription,
          clearTitle: !isFiltered
            ? CLEAR_SEARCH
            : isSearching
              ? CLEAR_SEARCH_AND_FILTERS
              : CLEAR_FILTERS,
          onClear: () => {
            setView((current: FleetView): FleetView => {
              return { ...getDefaultFleetView(), sort: current.sort };
            });
          },
        }),
        dataTestId: "fleet-filtered-empty",
      };
    };

  // ---- The table.

  const columns: Columns<FleetItem> = [
    {
      title: FLEET_CONSOLE_COPY.colName,
      key: "name",
      firstSortOrder: SortOrder.Ascending,
      type: FieldType.Element,
      wrapContent: true,
      wrapMaxWidthClassName: "max-w-80",
      getLineText: (item: FleetItem): string => {
        return item.name;
      },
      getElement: (item: FleetItem): ReactElement => {
        return (
          <AppLink
            to={item.resourceRoute}
            className="font-medium text-gray-900 hover:text-indigo-600 hover:underline"
            dataTestId={`fleet-resource-link-${item.id}`}
          >
            <bdi>
              <BreakableName text={item.name} />
            </bdi>
          </AppLink>
        );
      },
    },
    {
      title: FLEET_CONSOLE_COPY.colType,
      key: "kind",
      firstSortOrder: SortOrder.Ascending,
      type: FieldType.Element,
      hideBelowLargeScreen: true,
      foldInto: "name",
      getElement: (item: FleetItem): ReactElement => {
        return (
          <span className="inline-flex items-center gap-2 text-gray-700">
            <Icon
              icon={FLEET_KINDS[item.kind].icon}
              className="h-4 w-4 flex-none text-gray-500"
            />
            <span>{translate(FLEET_KINDS[item.kind].label)}</span>
          </span>
        );
      },
    },
    {
      title: FLEET_CONSOLE_COPY.colStatus,
      key: "status",
      firstSortOrder: SortOrder.Ascending,
      type: FieldType.Element,
      wrapContent: true,
      wrapMaxWidthClassName: "max-w-64",
      getElement: (item: FleetItem): ReactElement => {
        return (
          <div className="flex flex-col items-start gap-1">
            <Pill
              text={FLEET_STATUS_LABELS[item.status]}
              tone={FLEET_STATUS_TONES[item.status]}
              size={PillSize.Small}
            />
            {item.statusDetail ? (
              /*
               * What the other side said, mostly in English: in its own
               * direction, and no wider than it is, so that it stands under
               * the status on a page read from the right too. (Aligned to the
               * right, it lost its "…".)
               */
              <span
                dir="auto"
                className="line-clamp-2 w-fit max-w-full break-words text-xs text-red-700"
                title={item.statusDetail}
                data-testid={`fleet-status-detail-${item.id}`}
              >
                {item.statusDetail}
              </span>
            ) : (
              <></>
            )}
          </div>
        );
      },
    },
    {
      title: FLEET_CONSOLE_COPY.colVersion,
      key: "version",
      firstSortOrder: SortOrder.Ascending,
      type: FieldType.Element,
      getElement: (item: FleetItem): ReactElement => {
        if (item.probeRecord) {
          return (
            <ProbeVersionElement probe={item.probeRecord} variant="cell" />
          );
        }

        if (!item.agentKind || !item.version) {
          return <TableEmptyValue />;
        }

        return (
          <span className="whitespace-nowrap font-mono text-sm text-gray-900">
            <AgentVersion
              kind={item.agentKind}
              version={item.version}
              setupGuideRoute={item.setupGuideRoute}
              upgradeGuideContext={item.upgradeGuideContext}
            />
          </span>
        );
      },
    },
    {
      title: FLEET_CONSOLE_COPY.colLastSeen,
      key: "lastSeenAt",
      firstSortOrder: SortOrder.Descending,
      type: FieldType.Element,
      // How long ago, which is what tells a pause from an agent long gone.
      getElement: (item: FleetItem): ReactElement => {
        return <RelativeTimeCell date={item.lastSeenAt} />;
      },
    },
    {
      title: "Actions",
      type: FieldType.Actions,
      key: null,
      disableSort: true,
      disableCsvExport: true,
    },
  ];

  /*
   * One thing to do about a row that needs something, and none about one
   * that is fine. What is wrong comes before what is old, and its dialog
   * leads on to the upgrade.
   */
  const actionButtons: Array<ActionButtonSchema<FleetItem>> = [
    {
      title: FLEET_CONSOLE_COPY.actionTroubleshoot,
      icon: IconProp.Wrench,
      buttonStyleType: ButtonStyleType.NORMAL,
      placement: ActionButtonPlacement.Primary,
      isVisible: doesFleetItemNeedAttention,
      onClick: (item: FleetItem, onCompleteAction: () => void) => {
        setActiveModal({ item: item, mode: "troubleshoot" });
        onCompleteAction();
      },
    },
    {
      title: FLEET_CONSOLE_COPY.actionUpgrade,
      icon: IconProp.ArrowCircleUp,
      buttonStyleType: ButtonStyleType.NORMAL,
      placement: ActionButtonPlacement.Primary,
      isVisible: (item: FleetItem): boolean => {
        return canFleetItemUpgrade(item) && !doesFleetItemNeedAttention(item);
      },
      onClick: (item: FleetItem, onCompleteAction: () => void) => {
        setActiveModal({ item: item, mode: "upgrade" });
        onCompleteAction();
      },
    },
  ];

  return (
    <div data-testid="fleet-console">
      <Card
        title={FLEET_CONSOLE_COPY.title}
        description={FLEET_CONSOLE_COPY.description}
        headerLayout="toolbar"
        buttons={[headerToolbar]}
      >
        <div>
          {loadError && hasItems ? (
            <div className="mb-4">
              <Alert
                type={AlertType.WARNING}
                title={loadError}
                dataTestId="fleet-load-error"
              />
            </div>
          ) : (
            <></>
          )}

          {isLoading || hasItems ? (
            <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
              <FilterButtons
                options={getFleetShowOptions(counts, view.show)}
                selectedValue={view.show}
                ariaLabel={FLEET_CONSOLE_COPY.showLabel}
                dataTestId="fleet-show"
                className="flex-wrap"
                onSelect={(value: string) => {
                  changeView({ show: value as FleetShow });
                }}
              />
              <div className="w-full sm:w-56">
                <Dropdown
                  inputId="fleet-kind-filter"
                  ariaLabel={FLEET_CONSOLE_COPY.kindLabel}
                  placeholder={FLEET_CONSOLE_COPY.kindPlaceholder}
                  options={kindOptions}
                  value={kindOptions.find((option: DropdownOption): boolean => {
                    return option.value === view.kind;
                  })}
                  isClearable={true}
                  isCompact={true}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    changeView({ kind: (value as FleetKind) || null });
                  }}
                />
              </div>
            </div>
          ) : (
            <></>
          )}

          <Table<FleetItem>
            id="fleet-table"
            columns={columns}
            data={shownItems.slice(
              (page - 1) * itemsOnPage,
              page * itemsOnPage,
            )}
            actionButtons={actionButtons}
            getRowProps={(
              item: FleetItem,
            ): React.HTMLAttributes<HTMLElement> => {
              return {
                "data-testid": `fleet-row-${item.id}`,
              } as React.HTMLAttributes<HTMLElement>;
            }}
            singularLabel={FLEET_CONSOLE_COPY.singularLabel}
            pluralLabel={FLEET_CONSOLE_COPY.pluralLabel}
            isLoading={isLoading}
            error={hasItems ? "" : loadError}
            onRefreshClick={() => {
              void fetchFleet(false);
            }}
            emptyStateProps={getEmptyState()}
            currentPageNumber={page}
            totalItemsCount={shownItems.length}
            itemsOnPage={itemsOnPage}
            onNavigateToPage={(pageNumber: number, onPage: number) => {
              setItemsOnPage(onPage);
              changeView({ page: pageNumber });
            }}
            sortBy={view.sort.column}
            sortOrder={
              view.sort.isDescending
                ? SortOrder.Descending
                : SortOrder.Ascending
            }
            onSortChanged={(
              sortBy: keyof FleetItem | null,
              sortOrder: SortOrder,
            ) => {
              changeView({
                sort: sortBy
                  ? {
                      column: sortBy as FleetSortColumn,
                      isDescending: sortOrder === SortOrder.Descending,
                    }
                  : DEFAULT_FLEET_SORT,
              });
            }}
          />
        </div>
      </Card>

      {activeModal ? (
        <FleetTroubleshootModal
          item={activeModal.item}
          initialMode={activeModal.mode}
          onClose={() => {
            setActiveModal(null);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default FleetConsoleView;
