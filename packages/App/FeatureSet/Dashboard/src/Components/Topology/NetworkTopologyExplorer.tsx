import NetworkTopologyLiveView from "./NetworkTopologyLiveView";
import {
  FlatFallbackReason,
  HierarchyTopologyView,
  HierarchyTopologyViewInput,
  SiteTopologyFilterMode,
  SiteTopologyFilterOption,
  SiteTopologyHealthSummary,
  TOPOLOGY_DEVICES_PARAM,
  TOPOLOGY_SITE_PARAM,
  TopologyDrillState,
  buildSiteTopologyFilterOptions,
  canShowDeviceView,
  childNounInSentence,
  describeSiteTopologyFilter,
  describeUnattachedDevices,
  filterSitesByTopologyHealth,
  firstMatchingSiteId,
  flatFallbackReason,
  parseTopologyDrillState,
  resolveHierarchyTopologyView,
  summarizeSiteTopologyHealth,
} from "./HierarchyTopologyViewModel";
import SiteBreadcrumbs from "../NetworkSite/SiteBreadcrumbs";
import SiteCard from "../NetworkSite/SiteCard";
import SiteSearchBox from "../NetworkSite/SiteSearchBox";
import {
  SiteBreadcrumbEntry,
  SiteChildView,
  SiteChildrenResponse,
  parseSiteChildrenResponse,
} from "../NetworkSite/SiteHierarchyTypes";
import {
  filterSitesBySearch,
  isRemoteSearchable,
  normalizeSiteSearchText,
} from "../NetworkSite/SiteSearchUtil";
import { childTypeLabelFor } from "../NetworkSite/SiteMapViewModel";
import StatusChipGroup, { StatusChipOption } from "../Filters/StatusChipGroup";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import Loader, { LoaderType } from "Common/UI/Components/Loader/Loader";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import {
  TemplateValue,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";

/*
 * The network topology, entered through the hierarchy instead of all at
 * once.
 *
 * What this replaces: one flat graph of every device in the project. At the
 * scale issue #3320 reports — 21,700 devices across 949 sites — that graph
 * takes minutes to lay out, drops most of itself on the floor ("this
 * network is very large, so only part of it is shown"), and answers "what
 * needs attention right now" with a field of hundreds of unlabelled
 * two-node clusters that cannot be traced back to the store they came from.
 *
 * What it does instead: shows the levels the customer already models —
 * Region, Market, Unit — one level at a time, each row carrying the health
 * of every device beneath it, and opens the device topology when the drill
 * reaches the bottom. A level is a few dozen cards however large the estate
 * is, and the topology graph is only ever handed one site's devices.
 *
 * The flat map has NOT been deleted. It is what a project with no
 * hierarchy gets, what a project whose devices are not attached to sites
 * gets, and what the "All devices" toggle opens for anyone who wants it —
 * see resolveHierarchyTopologyView, which owns that decision and is tested
 * on its own.
 *
 * Fetch/refresh/render of the device graph itself still belongs to
 * NetworkTopologyLiveView; this component decides WHICH graph, and draws
 * the levels above it.
 */

export interface ComponentProps {
  /*
   * The layout the device topology opens on once the drill reaches it,
   * when the project has no default layout of its own (issue #5378 - the
   * live view reads it, and it wins). A drilled site defaults to "tiered" —
   * at one site the graph reads like a rack diagram — while the flat,
   * project-wide map keeps the force layout it has always had.
   */
  siteLayoutMode?: "force" | "tiered" | undefined;
}

const REFRESH_INTERVAL_MS: number = 60 * 1000;

// Debounce for mirroring drill state into the URL (Safari rate-limits it).
const QUERY_STRING_DEBOUNCE_MS: number = 200;

// The card and the search box look these up in the reader's language.
const CARD_TITLE: string = translationKey("Browse by site");
const CARD_DESCRIPTION: string = translationKey(
  "Start with a location to understand its network and find devices that need attention.",
);

const SEARCH_PLACEHOLDER: string = translationKey(
  "Search sites by name — anywhere in your network",
);

/*
 * How a load ended. "superseded" is not a failure: a newer request (a
 * drill, a refresh) took ownership of the page state while this one was in
 * flight, and whatever it loads is the right answer.
 */
type FetchOutcome = "loaded" | "failed" | "superseded";

function readDrillStateFromUrl(): TopologyDrillState {
  return parseTopologyDrillState({
    siteId: Navigation.getQueryStringByName(TOPOLOGY_SITE_PARAM),
    devices: Navigation.getQueryStringByName(TOPOLOGY_DEVICES_PARAM),
  });
}

/*
 * The copy under the header when the explorer has fallen back to the flat
 * device map. Each reason is a different situation and gets a different
 * sentence — "no sites yet" is an invitation, "sites but no devices in
 * them" is a misconfiguration worth naming, and "you asked for this" needs
 * no explanation at all.
 */
const FLAT_FALLBACK_COPY: Record<
  Exclude<FlatFallbackReason, null | "requested">,
  string
> = {
  "no-sites": translationKey(
    "You're viewing every device in one map. Organize devices into sites to explore your network by location.",
  ),
  "no-attached-devices": translationKey(
    "Your devices aren't assigned to sites yet. Set a site on each device to explore its network by location.",
  ),
};

const NetworkTopologyExplorer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();

  /*
   * Drill position. Read from the URL at mount so a link opens on the level
   * it names, and mirrored back to it (debounced, via replaceState) so what
   * is on screen survives a copy-paste and a reload.
   */
  const [currentSiteId, setCurrentSiteId] = useState<string | null>(
    (): string | null => {
      return readDrillStateFromUrl().siteId;
    },
  );
  const [requestedDeviceView, setRequestedDeviceView] = useState<boolean>(
    (): boolean => {
      return readDrillStateFromUrl().requestedDeviceView;
    },
  );

  const [levelData, setLevelData] = useState<SiteChildrenResponse | null>(null);
  /*
   * How many devices the device graph below holds, once it is read (null
   * until then): the note over a flat map is left out while there are none.
   */
  const [flatMapNodeCount, setFlatMapNodeCount] = useState<number | null>(null);
  /*
   * WHICH level `levelData` describes. Load-bearing, not bookkeeping: a
   * drill commits the new site id one render before the response for it
   * lands, so without this the component spends a whole round trip deriving
   * its view from the NEW id and the PREVIOUS level's children. Going back
   * to "All Sites" from a store did exactly that — isAtRoot with the
   * store's empty child list resolves to the flat map, which mounted the
   * project-wide device graph and fired the unscoped topology fetch this
   * whole feature exists to avoid, under a note claiming the project has no
   * sites.
   *
   * `undefined` means "nothing loaded yet", which is distinct from `null`
   * meaning "the root level is loaded".
   */
  const [loadedSiteId, setLoadedSiteId] = useState<string | null | undefined>(
    undefined,
  );
  const [error, setError] = useState<string>("");
  const [searchText, setSearchText] = useState<string>("");
  /*
   * Which health states the LEVEL is narrowed to. Opens on "all" and resets
   * on every drill: "needs attention" at one level says nothing about the
   * next, and arriving inside a region with the filter still on shows a
   * level that is mostly empty for a reason two rows up and easy to miss.
   */
  const [healthFilterMode, setHealthFilterMode] =
    useState<SiteTopologyFilterMode>("all");

  /*
   * Cancel-stale: every fetch takes a sequence number and only the latest
   * may write state, so a slow response for the previous level can never
   * clobber the current one.
   */
  const requestSeq: React.MutableRefObject<number> = useRef<number>(0);
  const isMounted: React.MutableRefObject<boolean> = useRef<boolean>(true);
  useEffect(() => {
    isMounted.current = true;
    return () => {
      isMounted.current = false;
    };
  }, []);

  const pendingQuery: React.MutableRefObject<Dictionary<string | null>> =
    useRef<Dictionary<string | null>>({});
  const queryTimer: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);
  const queueQueryStringUpdate: (params: Dictionary<string | null>) => void = (
    params: Dictionary<string | null>,
  ): void => {
    pendingQuery.current = { ...pendingQuery.current, ...params };
    if (queryTimer.current) {
      clearTimeout(queryTimer.current);
    }
    queryTimer.current = setTimeout(() => {
      Navigation.setQueryString(pendingQuery.current);
      pendingQuery.current = {};
    }, QUERY_STRING_DEBOUNCE_MS);
  };
  useEffect(() => {
    return () => {
      if (queryTimer.current) {
        clearTimeout(queryTimer.current);
      }
    };
  }, []);

  const fetchLevel: (
    siteId: string | null,
    isBackgroundRefresh: boolean,
  ) => Promise<FetchOutcome> = useCallback(
    async (
      siteId: string | null,
      isBackgroundRefresh: boolean,
    ): Promise<FetchOutcome> => {
      const seq: number = ++requestSeq.current;
      let outcome: FetchOutcome = "failed";

      if (!isBackgroundRefresh) {
        setError("");
      }

      try {
        const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
          "/network-site/children",
        );

        /*
         * Project scoping rides on the tenantid header that
         * ModelAPI.getCommonHeaders() sets from the current project.
         */
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: url,
            data: siteId ? { siteId: siteId } : {},
            headers: { ...ModelAPI.getCommonHeaders() },
          });

        if (!isMounted.current || seq !== requestSeq.current) {
          return "superseded";
        }

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        setLevelData(parseSiteChildrenResponse(response.data));
        setLoadedSiteId(siteId);
        setError("");
        outcome = "loaded";
      } catch (err) {
        /*
         * A failed background poll keeps showing the last good level — only
         * a foreground load surfaces the error state.
         */
        if (!isMounted.current || seq !== requestSeq.current) {
          outcome = "superseded";
        } else if (!isBackgroundRefresh) {
          setError(API.getFriendlyMessage(err));
        }
      }

      return outcome;
    },
    [],
  );

  const isAtRoot: boolean = currentSiteId === null;

  /*
   * Is what we hold actually the level the user is looking at? Everything
   * below reads `level` rather than `levelData`, so a drill in flight can
   * never resolve a view out of the previous level's children.
   */
  const hasCurrentLevel: boolean =
    levelData !== null && loadedSiteId === currentSiteId;
  const level: SiteChildrenResponse | null = hasCurrentLevel ? levelData : null;

  const breadcrumb: Array<SiteBreadcrumbEntry> = level?.breadcrumb || [];
  const currentSite: SiteBreadcrumbEntry | null =
    !isAtRoot && breadcrumb.length > 0
      ? breadcrumb[breadcrumb.length - 1]!
      : null;

  const allLevelSites: Array<SiteChildView> = level?.children || [];

  const viewInput: HierarchyTopologyViewInput = {
    isAtRoot: isAtRoot,
    isUnitLevel: Boolean(currentSite && currentSite.isUnitLevel),
    childCount: allLevelSites.length,
    attachedDeviceCount: level?.deviceScope.attachedDeviceCount ?? 0,
    requestedDeviceView: requestedDeviceView,
  };
  const view: HierarchyTopologyView = resolveHierarchyTopologyView(viewInput);

  /*
   * The device graph polls itself every minute, so while one is on screen
   * this component's own poll is pure waste — and at the root it is a poll
   * over every device in the project.
   */
  const isShowingDeviceGraph: boolean = view !== "hierarchy";
  const isShowingDeviceGraphRef: React.MutableRefObject<boolean> =
    useRef<boolean>(isShowingDeviceGraph);
  isShowingDeviceGraphRef.current = isShowingDeviceGraph;

  /*
   * How many drills' own reads are running. A refresh started on top of one
   * would take it over (requestSeq), and a refresh that then failed would
   * leave the drill with neither its level nor its error.
   */
  const drillReadsRunning: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    drillReadsRunning.current += 1;
    fetchLevel(currentSiteId, false)
      .catch((err: Error) => {
        setError(API.getFriendlyMessage(err));
      })
      .finally(() => {
        drillReadsRunning.current -= 1;
      });
  }, [currentSiteId, fetchLevel]);

  /*
   * The level on screen, read again every minute while the tab is shown
   * (#12441): none while it is hidden, one on coming back, and never on top
   * of a read still running, the last refresh's or a drill's.
   */
  useVisibilityAwareInterval(async (): Promise<void> => {
    if (isShowingDeviceGraphRef.current) {
      return;
    }
    if (drillReadsRunning.current > 0) {
      return;
    }
    try {
      await fetchLevel(currentSiteId, true);
    } catch {
      // Background refresh failures are non-fatal; keep the last level.
    }
  }, REFRESH_INTERVAL_MS);

  /*
   * A drill clears everything that belonged to the level being left.
   *
   * The frame between committing the new site id and the response landing
   * is covered by `hasCurrentLevel`, not by a loading flag: the id moves
   * here, the data lands later, and until the two agree the component shows
   * a loader rather than deriving a view from one level's id and another
   * level's children. Clearing `error` is part of that — a stale error would
   * route the next level to the failed-level card before it had a chance.
   */
  const changeSite: (siteId: string | null) => void = (
    siteId: string | null,
  ): void => {
    if (siteId === currentSiteId) {
      return;
    }
    setError("");
    setCurrentSiteId(siteId);
    setSearchText("");
    setHealthFilterMode("all");
    /*
     * A drill is a request for a LEVEL. Carrying "show me devices" into it
     * would open the next site's device map instead of the level the user
     * just clicked on.
     */
    setRequestedDeviceView(false);
    queueQueryStringUpdate({
      [TOPOLOGY_SITE_PARAM]: siteId,
      [TOPOLOGY_DEVICES_PARAM]: null,
    });
  };

  const changeDeviceView: (next: boolean) => void = (next: boolean): void => {
    setRequestedDeviceView(next);
    queueQueryStringUpdate({ [TOPOLOGY_DEVICES_PARAM]: next ? "1" : null });
  };

  /*
   * The whole project's device map, from wherever the reader is standing.
   *
   * Both halves of the transition are committed together and mirrored to
   * the URL in one write: dropping to the root without asking for devices
   * would land on the hierarchy again, and asking for devices without
   * dropping to the root would open the current site's own handful.
   */
  const showEveryDevice: () => void = (): void => {
    setError("");
    setCurrentSiteId(null);
    setSearchText("");
    setHealthFilterMode("all");
    setRequestedDeviceView(true);
    queueQueryStringUpdate({
      [TOPOLOGY_SITE_PARAM]: null,
      [TOPOLOGY_DEVICES_PARAM]: "1",
    });
  };

  /*
   * The level, narrowed. Search first, then health — so the chip counts
   * describe the rows the search left behind rather than a level the reader
   * cannot see.
   */
  const normalizedSearch: string = normalizeSiteSearchText(searchText);
  const searchedSites: Array<SiteChildView> = useMemo(() => {
    return filterSitesBySearch(allLevelSites, normalizedSearch);
  }, [allLevelSites, normalizedSearch]);

  const healthSummary: SiteTopologyHealthSummary = useMemo(() => {
    return summarizeSiteTopologyHealth(searchedSites);
  }, [searchedSites]);

  const visibleSites: Array<SiteChildView> = useMemo(() => {
    return filterSitesByTopologyHealth(searchedSites, healthFilterMode);
  }, [searchedSites, healthFilterMode]);

  /*
   * From the UNFILTERED list on purpose: the label names what the children
   * of this level ARE, and searching for one market does not turn a level
   * of Markets into a level of something else.
   */
  const childTypeLabel: string = childTypeLabelFor(allLevelSites);
  /*
   * The same noun in the plural, for the places a sentence needs one. Site
   * types are free text a customer wrote, so this goes through the shared
   * pluraliser rather than a "+ s" — "Search facilitys" is the tell that
   * two halves of the product disagree about somebody's own vocabulary.
   */
  // The level's children in a sentence: the customer's word, or "sites".
  const childrenInSentence: TemplateValue = childNounInSentence(
    childTypeLabel,
    true,
  );

  /*
   * Issue #3320's auto-zoom, at this level: the first site the filter
   * matched. The card is ringed and scrolled into view, and the hint row
   * offers to open it — so a filter lands the reader ON a relevant site
   * instead of somewhere in a grid they then have to search.
   *
   * Listing order, not worst-first: the card the page jumps to has to be
   * one the reader can find again by eye, and a hidden severity sort would
   * move it under them on the next poll.
   */
  const focusedSiteId: string | null = useMemo(() => {
    return firstMatchingSiteId(searchedSites, healthFilterMode);
  }, [searchedSites, healthFilterMode]);

  const gridRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (!focusedSiteId || !gridRef.current) {
      return;
    }
    const card: Element | null = gridRef.current.querySelector(
      `[data-testid="site-card-${focusedSiteId}"]`,
    );
    if (card && typeof card.scrollIntoView === "function") {
      card.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }, [focusedSiteId]);

  const focusedSite: SiteChildView | null = focusedSiteId
    ? visibleSites.find((site: SiteChildView) => {
        return site.id === focusedSiteId;
      }) || null
    : null;

  const chipOptions: Array<StatusChipOption> = useMemo(() => {
    return buildSiteTopologyFilterOptions(
      healthSummary,
      childTypeLabel,
      translator,
    ).map((option: SiteTopologyFilterOption): StatusChipOption => {
      return {
        value: option.value,
        label: option.label,
        description: option.description,
        color: option.color,
        count: option.count,
        testId: option.testId,
      };
    });
  }, [healthSummary, childTypeLabel, translator.language]);

  const refresh: () => void = (): void => {
    fetchLevel(currentSiteId, false).catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  };

  /*
   * ------------------------------------------------------------------
   * Chrome shared by every view
   * ------------------------------------------------------------------
   */

  const ownDeviceCount: number = level?.ownDeviceStats.total ?? 0;
  const showDeviceToggle: boolean = canShowDeviceView({
    view: view,
    isAtRoot: isAtRoot,
    ownDeviceCount: ownDeviceCount,
  });
  /*
   * The toggle also has to be reachable FROM the device view it opened —
   * otherwise "All devices" is a one-way door out of the hierarchy.
   */
  const showToggleFromDeviceView: boolean =
    requestedDeviceView && (level?.deviceScope.attachedDeviceCount ?? 0) > 0;

  /*
   * The header earns its place only when it can DO something: a breadcrumb
   * with somewhere to go back to, or a scope toggle. A root that fell back
   * to the flat map because the project has no sites (or no devices in
   * them) would otherwise show a lone, inert "All Sites" crumb above a map
   * that is not part of any hierarchy.
   */
  const showHeader: boolean =
    breadcrumb.length > 0 || showDeviceToggle || showToggleFromDeviceView;

  const deviceToggleLabels: { level: string; devices: string } = isAtRoot
    ? { level: CARD_TITLE, devices: translationKey("All devices") }
    : {
        level: translationKey("Sites here"),
        devices: translationKey("Devices here"),
      };

  const header: ReactElement = (
    <div className="mb-4 flex flex-col gap-3 rounded-xl border border-gray-200 bg-white px-4 py-3 md:flex-row md:items-center md:justify-between">
      <SiteBreadcrumbs breadcrumb={breadcrumb} onNavigate={changeSite} />
      {showDeviceToggle || showToggleFromDeviceView ? (
        <div
          role="group"
          aria-label={translateString("Topology scope")}
          data-testid="topology-hierarchy-scope-toggle"
          className="inline-flex flex-shrink-0 flex-wrap rounded-lg border border-gray-200 bg-gray-50 p-0.5"
        >
          {(
            [
              { value: false, label: deviceToggleLabels.level },
              { value: true, label: deviceToggleLabels.devices },
            ] as Array<{ value: boolean; label: string }>
          ).map((option: { value: boolean; label: string }): ReactElement => {
            const isActive: boolean = requestedDeviceView === option.value;
            return (
              <button
                key={option.label}
                type="button"
                title={option.label}
                aria-pressed={isActive}
                data-testid={`topology-hierarchy-scope-${
                  option.value ? "devices" : "level"
                }`}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                  isActive
                    ? "bg-white text-gray-900 shadow-sm ring-1 ring-gray-200"
                    : "text-gray-500 hover:text-gray-800"
                }`}
                onClick={() => {
                  changeDeviceView(option.value);
                }}
              >
                {translateString(option.label) || option.label}
              </button>
            );
          })}
        </div>
      ) : (
        <></>
      )}
    </div>
  );

  /*
   * ------------------------------------------------------------------
   * Loading and error
   * ------------------------------------------------------------------
   */

  /*
   * The loader covers the whole time the level in view has no data of its
   * own — the first load AND every drill. Guarding on `!levelData` instead
   * made it a first-load-only loader, which is what let a drill render the
   * previous level's data under the new level's id.
   */
  if (!hasCurrentLevel && !error) {
    return (
      <Card title={CARD_TITLE} description={CARD_DESCRIPTION}>
        <div className="flex flex-col items-center justify-center gap-3 py-20">
          <Loader loaderType={LoaderType.Bar} size={180} />
          <p className="text-sm text-gray-500">
            {translateString("Loading your network…")}
          </p>
        </div>
      </Card>
    );
  }

  /*
   * A failed load for THIS level. The header rides along so a failed drill
   * is not a dead end: the breadcrumb still walks back up, and Refresh
   * retries the level that failed. (Clicking the same card again cannot
   * help — changeSite no-ops on an unchanged target.)
   */
  if (!hasCurrentLevel) {
    return (
      <Card
        title={CARD_TITLE}
        description={CARD_DESCRIPTION}
        buttons={[
          {
            title: "Refresh",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Refresh,
            onClick: refresh,
          },
        ]}
      >
        <ErrorMessage message={error} />
        {/*
         * A way out that does not depend on the level that just failed.
         * Without it a failed drill is a dead end: the breadcrumb is built
         * from the level we could not load, and clicking the same card
         * again no-ops because the site id has already changed.
         */}
        {currentSiteId ? (
          <div className="mt-4 text-center">
            <button
              type="button"
              data-testid="topology-hierarchy-error-back"
              className="text-sm font-medium text-indigo-600 underline hover:text-indigo-800 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              onClick={() => {
                changeSite(null);
              }}
            >
              {translateString("Back to all sites")}
            </button>
          </div>
        ) : (
          <></>
        )}
      </Card>
    );
  }

  /*
   * ------------------------------------------------------------------
   * The device graph views
   * ------------------------------------------------------------------
   */

  if (view !== "hierarchy") {
    const fallbackReason: FlatFallbackReason = flatFallbackReason(viewInput);
    /*
     * The note explains a map that is there. With no device on it the map's
     * own empty state is the whole message: "You're viewing every device in
     * one map" above "No network topology discovered yet" said both.
     */
    const explanation: string =
      fallbackReason && fallbackReason !== "requested" && flatMapNodeCount !== 0
        ? FLAT_FALLBACK_COPY[fallbackReason]
        : "";

    return (
      <Fragment>
        {showHeader ? header : <></>}
        {explanation ? (
          <div
            className="mb-3 rounded-md border border-gray-200 bg-gray-50 px-4 py-2 text-sm text-gray-600"
            data-testid="topology-hierarchy-flat-note"
          >
            {translateString(explanation) || explanation}{" "}
            <Link
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.NETWORK_SITES] as Route,
              )}
              className="font-medium text-indigo-600 hover:text-indigo-800"
            >
              {translateString("Manage sites")}
            </Link>
          </div>
        ) : (
          <></>
        )}
        <NetworkTopologyLiveView
          /*
           * Remount when the scope changes. The live view owns a viewport,
           * a saved arrangement and a selection keyed to the node set it was
           * given; carrying those across a change of scope would frame the
           * new site's devices to the old site's coordinates.
           */
          key={currentSiteId || "all-devices"}
          siteId={currentSiteId || undefined}
          layoutMode={
            currentSiteId ? props.siteLayoutMode || "tiered" : "force"
          }
          /*
           * Names the exported PDF after the site, with the path to it.
           * Empty at the root, where the map is every device in the project.
           */
          scopeNames={
            currentSiteId
              ? breadcrumb.map((entry: SiteBreadcrumbEntry): string => {
                  return entry.name;
                })
              : []
          }
          onNodeCountChange={setFlatMapNodeCount}
        />
      </Fragment>
    );
  }

  /*
   * ------------------------------------------------------------------
   * The hierarchy level
   * ------------------------------------------------------------------
   */

  const unattachedNote: string = describeUnattachedDevices(
    level?.deviceScope || {
      attachedDeviceCount: 0,
      unattachedDeviceCount: 0,
    },
    translator,
  );

  return (
    <Fragment>
      {showHeader ? header : <></>}
      <Card
        title={currentSite ? currentSite.name : CARD_TITLE}
        description={
          currentSite
            ? translator.translateTemplate(
                "Explore the {{children}} in {{site}}. Each card includes the health of the devices below it.",
                { children: childrenInSentence, site: currentSite.name },
              )
            : CARD_DESCRIPTION
        }
        buttons={[
          {
            title: "Refresh",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Refresh,
            onClick: refresh,
          },
        ]}
      >
        {error ? (
          <div
            className="mb-3 rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-800"
            data-testid="topology-hierarchy-refresh-error"
          >
            <ErrorSentence
              template="{{error}} — showing the last level that loaded."
              error={error}
            />
          </div>
        ) : (
          <></>
        )}

        <div className="mb-4 flex flex-col gap-3">
          <div className="flex flex-col gap-3 md:flex-row md:items-center">
            {/*
             * Issue #3981: one box, two answers. Typing narrows the cards of
             * THIS level, as it always has; the dropdown under it finds a
             * site ANYWHERE in the hierarchy, printed with the path to it,
             * and picking one drills straight there — to a unit's device
             * topology without opening every level above it first.
             *
             * Wider than a level-only filter needed to be: the dropdown is
             * as wide as the box, and each hit carries its full path.
             */}
            <div className="md:w-96">
              <SiteSearchBox
                dataTestId="topology-hierarchy-search"
                placeholder={SEARCH_PLACEHOLDER}
                value={searchText}
                onChange={setSearchText}
                onSelectSite={changeSite}
                localMatchCount={searchedSites.length}
                localTotalCount={allLevelSites.length}
                childTypeLabel={childTypeLabel}
                /*
                 * The "x of y" line to the right already says how far the
                 * text narrowed this level.
                 */
                showLocalCount={false}
              />
            </div>
            <div className="flex flex-wrap items-center gap-3 md:ml-auto">
              <p
                className="text-xs text-gray-500"
                role="status"
                aria-live="polite"
                data-testid="topology-hierarchy-result-count"
              >
                {translator.translateTemplate(
                  "{{visible}} of {{total}} {{children}} · Updates every minute",
                  {
                    visible: translator.formatNumber(visibleSites.length),
                    total: translator.formatNumber(allLevelSites.length),
                    children: childrenInSentence,
                  },
                )}
              </p>
              {normalizedSearch || healthFilterMode !== "all" ? (
                <button
                  type="button"
                  data-testid="topology-hierarchy-reset-filters"
                  className="rounded-lg px-3 py-2 text-sm font-medium text-indigo-600 hover:bg-indigo-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-indigo-500"
                  onClick={() => {
                    setSearchText("");
                    setHealthFilterMode("all");
                  }}
                >
                  {translateString("Clear filters")}
                </button>
              ) : (
                <></>
              )}
            </div>
          </div>

          {/*
           * The health row. Its own line under the search box rather than a
           * second item beside it — "which of these needs me" is a different
           * question from "which of these am I looking for", and the chips
           * carry counts that make this row the level's status line as much
           * as its filter.
           */}
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
            <StatusChipGroup
              dataTestId="topology-hierarchy-health-filter"
              ariaLabel="Filter sites by health"
              options={chipOptions}
              value={healthFilterMode}
              onChange={(value: string) => {
                setHealthFilterMode(value as SiteTopologyFilterMode);
              }}
            />
            <p
              className="text-xs text-gray-500"
              data-testid="topology-hierarchy-filter-hint"
              /*
               * The filter's whole effect — how many matched, and which site
               * the page jumped to — is announced from this one line.
               * Without it the change is a ring and a scroll, both of which
               * are invisible to a screen reader.
               */
              role="status"
              aria-live="polite"
            >
              {describeSiteTopologyFilter({
                mode: healthFilterMode,
                summary: healthSummary,
                childTypeLabel: childTypeLabel,
                translator: translator,
              })}
            </p>
            {focusedSite ? (
              <button
                type="button"
                data-testid="topology-hierarchy-jump-to-first"
                aria-label={translator.translateTemplate(
                  "Open {{site}}, the first {{child}} that needs a look",
                  {
                    site: focusedSite.name,
                    child: childNounInSentence(childTypeLabel, false),
                  },
                )}
                className="rounded-md px-2 py-1 text-xs font-medium text-indigo-600 underline transition hover:text-indigo-800 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                onClick={() => {
                  changeSite(focusedSite.id);
                }}
              >
                {translator.translateTemplate("Open {{name}}", {
                  name: focusedSite.name,
                })}
              </button>
            ) : (
              <></>
            )}
          </div>
        </div>

        {unattachedNote ? (
          <p
            className="mb-3 text-xs text-gray-500"
            data-testid="topology-hierarchy-unattached-note"
          >
            {unattachedNote}{" "}
            <button
              type="button"
              data-testid="topology-hierarchy-show-every-device"
              className="font-medium text-indigo-600 underline hover:text-indigo-800"
              onClick={() => {
                /*
                 * "Every device" means the PROJECT's devices, so this goes
                 * to the root first. Toggling the device view where the
                 * reader happens to be standing would open that one site's
                 * own devices instead — a handful of switches under a
                 * sentence promising four hundred, and never the unattached
                 * ones the sentence is actually about.
                 */
                showEveryDevice();
              }}
            >
              {translateString("Show every device")}
            </button>
          </p>
        ) : (
          <></>
        )}

        {level?.childrenTruncated || level?.descendantCountsTruncated ? (
          <div
            className="mb-3 rounded-md border border-amber-200 bg-amber-50 px-4 py-2 text-sm text-amber-800"
            data-testid="topology-hierarchy-truncated-note"
          >
            {translateString(
              "This level is very large, so some of the rollups below may be partial. Search to narrow it down.",
            )}
          </div>
        ) : (
          <></>
        )}

        {visibleSites.length === 0 ? (
          <EmptyState
            id="topology-hierarchy-empty"
            icon={IconProp.FlowDiagram}
            title={
              normalizedSearch || healthFilterMode !== "all"
                ? "No sites match your filters"
                : "Nothing at this level yet"
            }
            description={
              normalizedSearch || healthFilterMode !== "all"
                ? /*
                   * An empty level is not an empty answer: the site being
                   * searched for is usually somewhere else in the hierarchy,
                   * and the search box's dropdown is where that shows up.
                   */
                  isRemoteSearchable(normalizedSearch)
                  ? translator.translateTemplate(
                      "No {{children}} at this level match. Click the search box to see matching sites from anywhere in your network, or clear the search and filters.",
                      { children: childrenInSentence },
                    )
                  : translator.translateTemplate(
                      "No {{children}} at this level match what you are looking for. Clear the search or the health filter to see the rest.",
                      { children: childrenInSentence },
                    )
                : currentSite
                  ? translator.translateTemplate(
                      "Nothing has been added inside {{site}} yet.",
                      { site: currentSite.name },
                    )
                  : translator.translateText(
                      "Nothing has been added inside this project yet.",
                    ) || ""
            }
          />
        ) : (
          <div
            ref={gridRef}
            data-testid="topology-hierarchy-grid"
            className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4"
          >
            {visibleSites.map((site: SiteChildView): ReactElement => {
              return (
                <SiteCard
                  key={site.id}
                  site={site}
                  isHighlighted={site.id === focusedSiteId}
                  onClick={changeSite}
                />
              );
            })}
          </div>
        )}

        {isAtRoot ? (
          <p className="mt-4 text-xs text-gray-500">
            <TranslatedSentence
              template="Sites are managed in {{networkSites}}."
              slots={{
                networkSites: (
                  <Link
                    to={RouteUtil.populateRouteParams(
                      RouteMap[PageMap.NETWORK_SITES] as Route,
                    )}
                    className="font-medium text-indigo-600 hover:text-indigo-800"
                  >
                    {translator.translateText("Network Sites")}
                  </Link>
                ),
              }}
            />
          </p>
        ) : (
          <></>
        )}
      </Card>
    </Fragment>
  );
};

export default NetworkTopologyExplorer;
