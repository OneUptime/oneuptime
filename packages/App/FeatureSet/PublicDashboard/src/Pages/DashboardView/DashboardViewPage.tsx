import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import useDashboardRefresh, {
  DashboardRefresh,
} from "Common/UI/Utils/UseDashboardRefresh";
import DashboardCanvas from "../../Components/DashboardCanvas";
import DashboardViewConfig, {
  AutoRefreshInterval,
  getAutoRefreshIntervalInMs,
} from "Common/Types/Dashboard/DashboardViewConfig";
import { formatAutoRefreshInterval } from "Common/Types/Dashboard/DashboardAutoRefresh";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject, ObjectType } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import API from "../../Utils/API";
import { PUBLIC_DASHBOARD_API_URL } from "../../Utils/Config";
import { getDashboardImageUrl } from "../../Utils/DashboardImages";
import {
  PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
  PUBLIC_DASHBOARD_IMAGES_FIELD,
} from "Common/Types/Dashboard/PublicDashboardImages";
import PublicDashboardWidgetContext from "../../Utils/WidgetContext";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import StoredDashboardViewConfig from "Common/Utils/Dashboard/StoredDashboardViewConfig";
import DefaultDashboardSize from "Common/Types/Dashboard/DashboardSize";
import { PromiseVoidFunction, VoidFunction } from "Common/Types/FunctionTypes";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import { DashboardTimeRangeZoom } from "Common/UI/Utils/UseDashboardTimeRangeZoom";
import useDashboardViewerSettings, {
  DashboardViewerSettings,
} from "Common/UI/Utils/UseDashboardViewerSettings";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import DashboardVariableUrlState from "Common/Utils/Dashboard/VariableUrlState";
import RangeStartAndEndDateView from "Common/UI/Components/Date/RangeStartAndEndDateView";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import MoreMenuDivider from "Common/UI/Components/MoreMenu/Divider";
import IconProp from "Common/Types/Icon/IconProp";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import DashboardVariableSelector from "./DashboardVariableSelector";
import DashboardSignOutButton, {
  DashboardSignedInVisitor,
} from "./DashboardSignedIn";
import { VariableValueChange } from "Common/UI/Components/Dashboard/DashboardVariableControl";
import MetricUtil from "../../../../Dashboard/src/Components/Metrics/Utils/Metrics";
import { setPublicDashboardContext } from "../../../../Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import PoweredByFooter from "../../Components/PoweredByFooter";
import ThemeMenu from "../../Components/ThemeMenu";
import LanguageSwitcher from "../../Components/LanguageSwitcher";
import ErrorPage from "../../Components/ErrorPage";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import {
  FORBIDDEN_COPY,
  LOAD_FAILED_COPY,
  NOT_FOUND_COPY,
} from "../../Components/PublicDashboardCopy";
import LogoPlate from "../../Components/LogoPlate";
import DashboardDescription from "../../Components/DashboardDescription";
import { getDefaultChoiceLabel } from "Common/UI/Utils/DefaultChoiceLabel";
import { getDashboardLinkWidgetIdFromSearch } from "Common/Utils/Dashboard/DashboardWidgetLink";
import {
  DASHBOARD_LINKED_WIDGET_MISSING,
  DASHBOARD_LINKED_WIDGET_MISSING_TEST_ID,
} from "Common/UI/Utils/DashboardWidgetLanding";
import Toast from "Common/UI/Utils/Toast";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { writeReaderTimeOfDay } from "Common/UI/Utils/ReaderMoments";
import {
  ComposedValue,
  Translator,
  composedValue,
} from "Common/UI/Utils/TranslateTemplate";
import {
  PUBLIC_AUTO_REFRESH_DEFAULT_CHOICE_TEST_ID,
  PUBLIC_AUTO_REFRESH_MENU_LABEL,
  PUBLIC_AUTO_REFRESH_MENU_TEST_ID,
  PUBLIC_FULLSCREEN_BUTTON_TEST_ID,
  PUBLIC_LAST_UPDATED_TEST_ID,
  PUBLIC_REFRESH_BUTTON_TEST_ID,
} from "./DashboardToolbarCopy";
import {
  PUBLIC_DASHBOARD_BOARD_TEST_ID,
  PUBLIC_DASHBOARD_FRAME_TEST_ID,
  PUBLIC_DASHBOARD_HEADER_TEST_ID,
  PUBLIC_DASHBOARD_PAGE_TEST_ID,
  PUBLIC_DASHBOARD_TOOLBAR_TEST_ID,
} from "./DashboardViewLayout";

export interface ComponentProps {
  dashboardId: ObjectID;
  onLoadComplete?: (() => void) | undefined;
  /*
   * Who is signed in, on a dashboard that asks its visitors to sign in
   * (#10250): the toolbar then offers Sign Out.
   */
  signedIn?: DashboardSignedInVisitor | null | undefined;
}

interface DashboardLoadError {
  kind: "not-found" | "forbidden" | "load-failed";
  statusCode?: number | undefined;
  detail?: string | undefined;
}

const getStatusCodeFromError: (value: unknown) => number | undefined = (
  value: unknown,
): number | undefined => {
  if (value instanceof HTTPErrorResponse) {
    return value.statusCode;
  }

  if (value && typeof value === "object") {
    const obj: Record<string, unknown> = value as Record<string, unknown>;

    if (typeof obj["statusCode"] === "number") {
      return obj["statusCode"];
    }

    const response: unknown = obj["response"];

    if (response && typeof response === "object") {
      const status: unknown = (response as Record<string, unknown>)["status"];

      if (typeof status === "number") {
        return status;
      }
    }
  }

  return undefined;
};

const classifyDashboardLoadError: (value: unknown) => DashboardLoadError = (
  value: unknown,
): DashboardLoadError => {
  const statusCode: number | undefined = getStatusCodeFromError(value);

  if (statusCode === 404) {
    return {
      kind: "not-found",
      statusCode: 404,
    };
  }

  if (statusCode === 403) {
    return {
      kind: "forbidden",
      statusCode: 403,
    };
  }

  const friendly: string = API.getFriendlyErrorMessage(value as Error);

  return {
    kind: "load-failed",
    statusCode: statusCode,
    detail: friendly || undefined,
  };
};

const DashboardViewPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The board's time range and auto-refresh as this visitor has them,
   * shared with the authenticated dashboard (issue #5080): the link's
   * (?range=, ?refresh=), else the visitor's own pick that their browser
   * remembers for this dashboard, else the dashboard's defaults, else the
   * past hour with no auto-refresh. Inside it, the board's one time range
   * plus the undo behind drag-to-zoom, so a panel gesture means the same
   * thing on both surfaces.
   */
  const viewerSettings: DashboardViewerSettings = useDashboardViewerSettings({
    dashboardId: props.dashboardId.toString(),
  });
  const timeRangeZoom: DashboardTimeRangeZoom = viewerSettings.timeRangeZoom;
  const startAndEndDate: RangeStartAndEndDateTime =
    timeRangeZoom.startAndEndDate;

  const autoRefreshInterval: AutoRefreshInterval =
    viewerSettings.autoRefreshInterval;
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastUpdatedAt, setLastUpdatedAt] = useState<Date | null>(null);
  const refreshTimeoutRef: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [dashboardVariables, setDashboardVariables] = useState<
    Array<DashboardVariable>
  >([]);

  /*
   * The board's refresh count, and its refreshes: each one settles once the
   * reads it sent have all answered, and the auto-refresh sends nothing
   * while the last one's are still on their way back (UseDashboardRefresh,
   * #12438). Each refresh shows a brief indicator, and the time the board
   * was updated.
   */
  const showRefreshing: () => void = useCallback((): void => {
    if (refreshTimeoutRef.current) {
      clearTimeout(refreshTimeoutRef.current);
    }
    setIsRefreshing(true);
    setLastUpdatedAt(OneUptimeDate.getCurrentDate());
    refreshTimeoutRef.current = setTimeout(() => {
      setIsRefreshing(false);
      refreshTimeoutRef.current = null;
    }, 500);
  }, []);

  const dashboardRefresh: DashboardRefresh = useDashboardRefresh({
    onRefresh: showRefreshing,
  });
  const refreshTick: number = dashboardRefresh.refreshTick;

  // The board itself: as wide as the page.
  const boardRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  const [dashboardTotalWidth, setDashboardTotalWidth] = useState<number>(0);
  const [rawDashboardName, setRawDashboardName] = useState<string>("");
  const [logoUrl, setLogoUrl] = useState<string | null>(null);
  // The logo made for the dark theme, drawn instead while the page is dark.
  const [darkThemeLogoUrl, setDarkThemeLogoUrl] = useState<string | null>(null);
  const [pageDescription, setPageDescription] = useState<string>("");
  const [metricTypes, setMetricTypes] = useState<Array<MetricType>>([]);

  const handleResize: VoidFunction = (): void => {
    setDashboardTotalWidth(boardRef.current?.offsetWidth || 0);
  };

  useEffect(() => {
    setDashboardTotalWidth(boardRef.current?.offsetWidth || 0);
    window.addEventListener("resize", handleResize);

    return () => {
      window.removeEventListener("resize", handleResize);
    };
  }, []);

  const [dashboardViewConfig, setDashboardViewConfig] =
    useState<DashboardViewConfig>({
      _type: ObjectType.DashboardViewConfig,
      components: [],
      heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
    });

  const [error, setError] = useState<DashboardLoadError | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isFullscreen, setIsFullscreen] = useState<boolean>(false);

  /*
   * The widget the link names (?widget=<id>, #10084), as the dashboard
   * inside OneUptime reads it: the board lands on it once it is drawn, and
   * a widget it no longer has opens the board at its top, saying so. Read
   * once, as the page opens - the password prompt hands the link on whole.
   */
  const [linkedWidgetId] = useState<string>((): string => {
    return getDashboardLinkWidgetIdFromSearch(window.location.search);
  });

  const onLinkedWidgetMissing: () => void = useCallback((): void => {
    Toast.info(
      translator.translateText(DASHBOARD_LINKED_WIDGET_MISSING) ||
        DASHBOARD_LINKED_WIDGET_MISSING,
      { dataTestId: DASHBOARD_LINKED_WIDGET_MISSING_TEST_ID },
    );
  }, [translator]);

  const hasComponents: boolean = Boolean(
    dashboardViewConfig &&
      dashboardViewConfig.components &&
      dashboardViewConfig.components.length > 0,
  );

  const fetchDashboardViewConfig: PromiseVoidFunction =
    async (): Promise<void> => {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(PUBLIC_DASHBOARD_API_URL.toString()).addRoute(
            `/view-config/${props.dashboardId.toString()}`,
          ),
          // The logos named by their files, each drawn from its own route.
          data: {
            [PUBLIC_DASHBOARD_IMAGES_FIELD]: PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
          },
        });

      if (response instanceof HTTPErrorResponse || response.isFailure()) {
        setError(classifyDashboardLoadError(response));
        return;
      }

      if (!response.data) {
        setError({
          kind: "not-found",
          statusCode: 404,
        });
        return;
      }

      /*
       * Read the way the dashboard app reads it (issue #4571): a config the
       * server stored in another shape, or with widgets this version cannot
       * draw, opens with what can be shown instead of not at all.
       */
      const config: DashboardViewConfig = StoredDashboardViewConfig.read(
        response.data["dashboardViewConfig"],
      );

      setDashboardViewConfig(config);
      setRawDashboardName(
        (response.data["pageTitle"] as string) ||
          (response.data["name"] as string) ||
          "",
      );
      setPageDescription((response.data["pageDescription"] as string) || "");

      /*
       * The logos, from their own routes (#12479): the browser keeps each,
       * and the board no longer waits for their bytes inside this answer.
       */
      setLogoUrl(
        getDashboardImageUrl({
          route: "logo",
          dashboardId: props.dashboardId.toString(),
          fileId: response.data["logoFileId"],
        }),
      );
      setDarkThemeLogoUrl(
        getDashboardImageUrl({
          route: "dark-theme-logo",
          dashboardId: props.dashboardId.toString(),
          fileId: response.data["darkThemeLogoFileId"],
        }),
      );

      /*
       * The dashboard's own default time range and auto-refresh, for a
       * visitor on the default; a link's or the visitor's own pick stays.
       */
      viewerSettings.applySavedDefaults(config);

      if (config.variables) {
        const urlSelections: ReturnType<
          typeof DashboardVariableUrlState.parseFromSearch
        > = DashboardVariableUrlState.parseFromSearch(window.location.search);
        const withUrl: Array<DashboardVariable> =
          DashboardVariableUrlState.applyUrlToVariables(
            config.variables,
            urlSelections,
          );
        setDashboardVariables(withUrl);
      }

      setLastUpdatedAt(OneUptimeDate.getCurrentDate());
    };

  /*
   * Best-effort: drives the unit labels shown in chart legends. Each widget
   * also loads metric types on its own for unit conversion, so a failure
   * here never blocks the dashboard from rendering.
   */
  const fetchMetricTypes: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const result: { metricTypes: Array<MetricType> } =
        await MetricUtil.loadAllMetricsTypes({ includeAttributes: false });
      setMetricTypes(result.metricTypes);
    } catch {
      setMetricTypes([]);
    }
  };

  const loadPage: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError(null);

    /*
     * Route the shared widgets' reads to the public, dashboard-scoped
     * endpoints under /public-dashboard-api, through this app's API client,
     * so any auth redirect lands on the master-password page and never on
     * /accounts/login (see PublicDashboardWidgetContext).
     */
    setPublicDashboardContext(
      PublicDashboardWidgetContext.build(props.dashboardId),
    );

    try {
      await Promise.all([fetchDashboardViewConfig(), fetchMetricTypes()]);
    } catch (err) {
      setError(classifyDashboardLoadError(err));
    }

    setIsLoading(false);
    props.onLoadComplete?.();
  };

  useEffect(() => {
    loadPage().catch((err: Error) => {
      setError(classifyDashboardLoadError(err));
    });

    return () => {
      // Stop routing widget reads to the public endpoints once this page unmounts.
      setPublicDashboardContext(null);
      if (refreshTimeoutRef.current) {
        clearTimeout(refreshTimeoutRef.current);
        refreshTimeoutRef.current = null;
      }
    };
  }, []);

  /*
   * Auto-refresh. The interval starts no new refresh while the promise of
   * its last one is pending: a board whose reads take longer than its
   * interval skips a refresh instead of sending them all again on top
   * (#12438).
   */
  useVisibilityAwareInterval(
    dashboardRefresh.autoRefresh,
    getAutoRefreshIntervalInMs(autoRefreshInterval),
  );

  const dashboardCanvasRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  useEffect(() => {
    const handleFullscreenChange: VoidFunction = (): void => {
      setIsFullscreen(Boolean(document.fullscreenElement));
      setDashboardTotalWidth(boardRef.current?.offsetWidth || 0);
    };

    document.addEventListener("fullscreenchange", handleFullscreenChange);

    return () => {
      document.removeEventListener("fullscreenchange", handleFullscreenChange);
    };
  }, []);

  // Once the board is drawn, the width its widgets are laid out in.
  useEffect(() => {
    if (!isLoading) {
      setDashboardTotalWidth(boardRef.current?.offsetWidth || 0);
    }
  }, [isLoading]);

  if (error) {
    if (error.kind === "not-found") {
      return (
        <ErrorPage
          code="404"
          title={NOT_FOUND_COPY.title}
          description={NOT_FOUND_COPY.description}
          nextStep={NOT_FOUND_COPY.nextStep}
        />
      );
    }

    if (error.kind === "forbidden") {
      return (
        <ErrorPage
          code="403"
          title={FORBIDDEN_COPY.title}
          description={FORBIDDEN_COPY.description}
          nextStep={FORBIDDEN_COPY.nextStep}
          tryAgain={{
            text: FORBIDDEN_COPY.tryAgain,
            onClick: () => {
              void loadPage();
            },
          }}
        />
      );
    }

    return (
      <ErrorPage
        code={error.statusCode ? String(error.statusCode) : "!"}
        title={LOAD_FAILED_COPY.title}
        description={
          error.detail ? (
            <ErrorInSentence message={error.detail} showWhereToLook={true} />
          ) : (
            LOAD_FAILED_COPY.description
          )
        }
        nextStep={LOAD_FAILED_COPY.nextStep}
        tryAgain={{
          text: LOAD_FAILED_COPY.tryAgain,
          onClick: () => {
            void loadPage();
          },
        }}
      />
    );
  }

  if (isLoading) {
    return <PageSkeleton />;
  }

  const dashboardName: string =
    rawDashboardName ||
    translator.translateText("Untitled Dashboard") ||
    "Untitled Dashboard";

  const defaultAutoRefreshChoiceValue: string | ComposedValue =
    viewerSettings.defaultAutoRefreshInterval === AutoRefreshInterval.OFF
      ? "Off"
      : composedValue((sentence: Translator): string => {
          return (
            formatAutoRefreshInterval(
              viewerSettings.defaultAutoRefreshInterval,
              sentence.language,
            ) || ""
          );
        });

  const activeAutoRefreshLabel: string =
    autoRefreshInterval !== AutoRefreshInterval.OFF
      ? formatAutoRefreshInterval(autoRefreshInterval, translator.language) ||
        ""
      : "";

  const toggleFullscreen: VoidFunction = (): void => {
    if (document.fullscreenElement) {
      if (typeof document.exitFullscreen === "function") {
        void document.exitFullscreen();
      }
      return;
    }

    const pageElement: HTMLDivElement | null = dashboardCanvasRef.current;

    if (!pageElement) {
      return;
    }

    if (typeof pageElement.requestFullscreen === "function") {
      void pageElement.requestFullscreen();
    }
  };

  /*
   * The page and the canvas take the dashboard's own grounds
   * (Common/UI/Styles/Theme.css), the ones the dashboard your team sees is
   * drawn on, so each is right in the light theme and the dark one.
   *
   * The page is the width of the screen, and so is the board: it lays its
   * widgets out in that width (DashboardViewLayout), on a phone one under
   * another. Full Screen fullscreens this outer page container so the
   * sticky toolbar (time range, variables, auto-refresh, theme, language,
   * and Exit Full Screen) stays usable in fullscreen.
   */
  return (
    <div
      ref={dashboardCanvasRef}
      className={isFullscreen ? "min-h-screen overflow-y-auto" : "min-h-screen"}
      style={{
        background: "var(--ou-background-primary, #f8f9fb)",
      }}
      data-testid={PUBLIC_DASHBOARD_PAGE_TEST_ID}
      data-fullscreen={isFullscreen ? "true" : "false"}
    >
      {/* Header */}
      <div
        className={
          isFullscreen
            ? "sticky top-0 z-20 bg-white border-b border-gray-200"
            : "bg-white border-b border-gray-200"
        }
        style={{
          boxShadow: "var(--ou-shadow-sm, 0 1px 3px 0 rgba(0, 0, 0, 0.05))",
        }}
        data-testid={PUBLIC_DASHBOARD_HEADER_TEST_ID}
      >
        <div
          className={
            isFullscreen
              ? "w-full px-4 py-2.5 sm:px-6"
              : "w-full px-4 py-4 sm:px-6"
          }
        >
          {/*
           * The title and the toolbar on one row while the title keeps room
           * to be read (18rem); on a phone the toolbar moves under it, at
           * the right, and the title has the whole width - beside the
           * toolbar a phone cut a dashboard's name down to its first word.
           */}
          <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
            {/* Logo + Title + Description */}
            <div className="flex min-w-0 flex-1 basis-72 items-center gap-3 sm:gap-4">
              {/*
               * The logo, or while the page is dark the logo made for the
               * dark theme (LogoPlate). A dashboard with only a dark theme
               * logo shows it on the dark page and nothing on the light one.
               */}
              {(logoUrl || darkThemeLogoUrl) && (
                <LogoPlate
                  className="flex-shrink-0"
                  darkLogo={
                    darkThemeLogoUrl ? (
                      <img
                        src={darkThemeLogoUrl}
                        alt={dashboardName}
                        className="h-8 w-auto object-contain"
                      />
                    ) : undefined
                  }
                >
                  {logoUrl ? (
                    <img
                      src={logoUrl}
                      alt={dashboardName}
                      className="h-8 w-auto object-contain"
                    />
                  ) : undefined}
                </LogoPlate>
              )}
              <div className="min-w-0">
                {/*
                 * Two lines at most on a phone, one beside the toolbar: a
                 * long name ends in an ellipsis rather than off the page.
                 */}
                <h1 className="line-clamp-2 break-words text-lg font-semibold text-gray-900 sm:line-clamp-1">
                  {dashboardName}
                </h1>
                {/*
                 * Two lines, and Show more when it holds more: cut to one
                 * line, a phone had no way to read the rest.
                 */}
                {pageDescription && !isFullscreen && (
                  <DashboardDescription text={pageDescription} />
                )}
              </div>
            </div>

            {/* Controls */}
            <div
              className="ml-auto flex flex-wrap items-center justify-end gap-2"
              data-testid={PUBLIC_DASHBOARD_TOOLBAR_TEST_ID}
            >
              {isRefreshing && (
                <span className="inline-flex items-center gap-1.5 text-xs text-blue-600">
                  <span className="w-1.5 h-1.5 bg-blue-500 rounded-full animate-pulse"></span>
                  {translator.translateText("Refreshing")}
                </span>
              )}

              {timeRangeZoom.isZoomed && (
                <Button
                  icon={IconProp.MagnifyingGlassMinus}
                  title="Reset Zoom"
                  buttonStyle={ButtonStyleType.HOVER_PRIMARY_OUTLINE}
                  onClick={() => {
                    timeRangeZoom.resetZoom();
                  }}
                  tooltip="Reset to the time range before the zoom"
                />
              )}

              {hasComponents && (
                <Button
                  icon={IconProp.Refresh}
                  buttonStyle={ButtonStyleType.ICON}
                  dataTestId={PUBLIC_REFRESH_BUTTON_TEST_ID}
                  onClick={dashboardRefresh.refresh}
                  tooltip="Refresh now"
                  ariaLabel="Refresh"
                  disabled={isRefreshing}
                />
              )}

              {hasComponents && (
                <MoreMenu
                  menuIcon={IconProp.Clock}
                  showChevron={true}
                  text={activeAutoRefreshLabel}
                  ariaLabel={PUBLIC_AUTO_REFRESH_MENU_LABEL}
                  dataTestId={PUBLIC_AUTO_REFRESH_MENU_TEST_ID}
                >
                  {[
                    /*
                     * First, the dashboard's own interval, "Default (1m)":
                     * the way back from a pick of the visitor's own, which
                     * their browser remembers for this dashboard.
                     */
                    <MoreMenuItem
                      key="default"
                      text={getDefaultChoiceLabel({
                        translator,
                        value: defaultAutoRefreshChoiceValue,
                      })}
                      isUserContent={true}
                      icon={
                        viewerSettings.isOnDefaultAutoRefresh
                          ? IconProp.Check
                          : undefined
                      }
                      isIconSpaceReserved={true}
                      isChecked={viewerSettings.isOnDefaultAutoRefresh}
                      dataTestId={PUBLIC_AUTO_REFRESH_DEFAULT_CHOICE_TEST_ID}
                      onClick={() => {
                        viewerSettings.pickDefaultAutoRefreshInterval();
                      }}
                    />,
                    <MoreMenuDivider key="default-divider" />,
                    ...Object.values(AutoRefreshInterval).map(
                      (interval: AutoRefreshInterval) => {
                        /*
                         * A list of choices, so its mark is the tick on the
                         * one in use - as the dashboard's own auto-refresh
                         * picker shows it - and the others keep the tick's
                         * space, so every label lines up. While the visitor
                         * is on the default, its choice above has the tick.
                         */
                        const isInUse: boolean =
                          !viewerSettings.isOnDefaultAutoRefresh &&
                          interval === autoRefreshInterval;
                        const isOff: boolean =
                          interval === AutoRefreshInterval.OFF;

                        return (
                          <MoreMenuItem
                            key={interval}
                            text={
                              isOff
                                ? "Off"
                                : formatAutoRefreshInterval(
                                    interval,
                                    translator.language,
                                  ) || ""
                            }
                            isUserContent={!isOff}
                            icon={isInUse ? IconProp.Check : undefined}
                            isIconSpaceReserved={true}
                            isChecked={isInUse}
                            onClick={() => {
                              viewerSettings.pickAutoRefreshInterval(interval);
                            }}
                          />
                        );
                      },
                    ),
                  ]}
                </MoreMenu>
              )}

              {/*
               * Light, Dark or Auto - the dashboard's own - for this visitor,
               * on every public dashboard, unless its link names a theme.
               */}
              <ThemeMenu />

              <LanguageSwitcher />

              {props.signedIn ? (
                <DashboardSignOutButton signedIn={props.signedIn} />
              ) : (
                <></>
              )}

              <Button
                icon={isFullscreen ? IconProp.Collapse : IconProp.Expand}
                title={isFullscreen ? "Exit Full Screen" : undefined}
                buttonStyle={
                  isFullscreen ? ButtonStyleType.OUTLINE : ButtonStyleType.ICON
                }
                dataTestId={PUBLIC_FULLSCREEN_BUTTON_TEST_ID}
                onClick={toggleFullscreen}
                tooltip={isFullscreen ? "Exit Full Screen" : "Full Screen"}
                ariaLabel={isFullscreen ? "Exit Full Screen" : "Full Screen"}
              />
            </div>
          </div>

          {/* Time range + variables row */}
          {hasComponents && (
            <div className="flex items-center gap-3 mt-3 flex-wrap">
              <div>
                <RangeStartAndEndDateView
                  dashboardStartAndEndDate={startAndEndDate}
                  onChange={(newRange: RangeStartAndEndDateTime) => {
                    /*
                     * An explicit pick is a new baseline, not a zoom — it
                     * retires the "reset" affordance instead of offering
                     * to jump back to a range the user just left. A preset
                     * is remembered for this dashboard and goes in the
                     * address; a custom range is not.
                     */
                    viewerSettings.pickTimeRange(newRange);
                  }}
                  defaultRange={viewerSettings.defaultTimeRange}
                  isOnDefaultRange={viewerSettings.isOnDefaultTimeRange}
                  onDefaultRangeSelect={viewerSettings.pickDefaultTimeRange}
                />
              </div>

              {dashboardVariables.length > 0 && (
                <>
                  {/*
                   * Between the time range and the variables on one line;
                   * on a phone they wrap, and a rule would hang at the end
                   * of the first line.
                   */}
                  <div className="w-px h-5 bg-gray-200 max-sm:hidden"></div>
                  <DashboardVariableSelector
                    variables={dashboardVariables}
                    dashboardId={props.dashboardId}
                    onVariableValueChange={(
                      variableId: string,
                      change: VariableValueChange,
                    ) => {
                      const updated: Array<DashboardVariable> =
                        dashboardVariables.map((v: DashboardVariable) => {
                          if (v.id === variableId) {
                            return {
                              ...v,
                              selectedValue:
                                change.selectedValues !== undefined
                                  ? undefined
                                  : change.selectedValue,
                              selectedValues: change.selectedValues,
                            };
                          }
                          return v;
                        });
                      setDashboardVariables(updated);
                      DashboardVariableUrlState.writeToBrowserUrl(updated);
                      // Trigger refresh when variable changes
                      dashboardRefresh.refresh();
                    }}
                  />
                </>
              )}

              {lastUpdatedAt && (
                <span
                  className="ml-auto text-xs text-gray-500 whitespace-nowrap"
                  data-testid={PUBLIC_LAST_UPDATED_TEST_ID}
                >
                  {translator.translateTemplate("Updated {{time}}", {
                    time: writeReaderTimeOfDay(lastUpdatedAt),
                  })}
                </span>
              )}
            </div>
          )}
        </div>
      </div>

      {/*
       * Dashboard Canvas: the board in a frame of its own.
       */}
      <div
        className="mt-3"
        style={{ background: "var(--ou-surface-primary, #ffffff)" }}
        data-testid={PUBLIC_DASHBOARD_FRAME_TEST_ID}
      >
        <div ref={boardRef} data-testid={PUBLIC_DASHBOARD_BOARD_TEST_ID}>
          <DashboardCanvas
            dashboardViewConfig={dashboardViewConfig}
            onDashboardViewConfigChange={(_config: DashboardViewConfig) => {
              // Read-only in public view
            }}
            isEditMode={false}
            selectedComponentId={null}
            onComponentSelected={(_id: ObjectID) => {
              // No selection in public view
            }}
            onComponentUnselected={() => {
              // No unselection in public view
            }}
            currentTotalDashboardWidthInPx={dashboardTotalWidth}
            dashboardStartAndEndDate={startAndEndDate}
            metrics={{
              metricTypes: metricTypes,
              telemetryAttributes: [],
            }}
            refreshTick={refreshTick}
            variables={dashboardVariables}
            dashboardId={props.dashboardId.toString()}
            onDashboardTimeRangeSelect={timeRangeZoom.zoomToTimeRange}
            onDashboardTimeRangeReset={timeRangeZoom.resetZoom}
            isDashboardTimeRangeZoomed={timeRangeZoom.isZoomed}
            landingWidgetId={linkedWidgetId || undefined}
            onLandingWidgetMissing={onLinkedWidgetMissing}
          />
        </div>
      </div>

      {/* Footer */}
      <PoweredByFooter />
    </div>
  );
};

export default DashboardViewPage;
