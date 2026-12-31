import MonitorOverview from "../../Components/Monitor/MonitorOverview";
import StatusHeroBanner, {
  StatusHeroBannerKind,
} from "../../Components/StatusHeroBanner/StatusHeroBanner";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import Page from "../../Components/Page/Page";
import Section from "../../Components/Section/Section";
import IncidentGroup from "../../Types/IncidentGroup";
import ScheduledMaintenanceGroup from "../../Types/ScheduledMaintenanceGroup";
import API from "../../Utils/API";
import { DASHBOARD_URL_OF_PREVIEW } from "../../Utils/Config";
import { readOverview, takeOverviewReadAhead } from "../../Utils/OverviewRead";
import { getStatusPageResourcesByIdPath } from "Common/Types/StatusPage/StatusPageResourcesLink";
import StatusPageUtil from "../../Utils/StatusPage";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import { getAnnouncementEventItem } from "../Announcement/Detail";
import { getIncidentEventItem, getEpisodeEventItem } from "../Incidents/Detail";
import PageComponentProps from "../PageComponentProps";
import EpisodeGroup from "../../Types/EpisodeGroup";
import { getScheduledEventEventItem } from "../ScheduledEvent/Detail";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { Green } from "Common/Types/BrandColors";
import OneUptimeDate from "Common/Types/Date";
import {
  formatReaderFigure,
  formatReaderNumber,
} from "Common/Types/DateLanguage";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import EventItem from "Common/UI/Components/EventItem/EventItem";
import { DayBarsColumn } from "Common/UI/Components/Graphs/DayBars";
import { OverviewSkeleton } from "../../Components/Skeleton/PageSkeletons";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import Navigation from "Common/UI/Utils/Navigation";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodePublicNote from "Common/Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentEpisodeStateTimeline from "Common/Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import {
  MonitorGroupUptimeDailyAggregate,
  UptimeDailyAggregate,
} from "Common/Types/StatusPage/UptimeDailyAggregate";
import UptimeDailyAggregateUtil from "Common/Utils/StatusPage/UptimeDailyAggregateUtil";
import MonitorGroupUptimeDailyAggregateUtil from "Common/Utils/StatusPage/MonitorGroupUptimeDailyAggregateUtil";
import { MergedDowntimeTotals } from "Common/Types/StatusPage/MergedDowntimeTotals";
import MonitorGroupMergedDowntimeUtil from "Common/Utils/StatusPage/MonitorGroupMergedDowntimeUtil";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenancePublicNote from "Common/Models/DatabaseModels/ScheduledMaintenancePublicNote";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageAnnouncement from "Common/Models/DatabaseModels/StatusPageAnnouncement";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageHistoryChartBarColorRule from "Common/Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import React, {
  FunctionComponent,
  ReactElement,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { formatUptimePercentFigure } from "../../Utils/UptimeFigure";
import { translateStatusName } from "../../Utils/StatusTranslation";
import { StateListType } from "Common/Utils/StateOrder";
import UptimePrecision from "Common/Types/StatusPage/UptimePrecision";
import StatusPageGroupViewMode from "Common/Types/StatusPage/StatusPageGroupViewMode";
import StatusPageResourceUptimeUtil from "Common/Utils/StatusPage/ResourceUptime";
import DayUptimeGraphUtil from "Common/Utils/Uptime/DayUptimeGraphUtil";
import StatusPageGroupStatusAggregationUtil from "Common/Utils/StatusPage/GroupStatusAggregation";
import StatusPageGroupTreeUtil, {
  StatusPageGroupTreeIndex,
  StatusPageGroupTreeNode,
} from "Common/Utils/StatusPage/GroupTree";
/*
 * A grid's rows and columns, read as the Dashboard's Resources screen reads
 * them - but not through that screen's model (ResourceExplorer), which this
 * page does not draw and which its first load would then carry.
 */
import parseGridAxisValues from "Common/Utils/StatusPage/GridAxisValues";
import StatusPageGroupNestingLayoutUtil, {
  StatusPageGroupRollupKind,
} from "Common/Utils/StatusPage/GroupNestingLayout";
import ServiceHoursNote from "Common/UI/Components/ServiceHours/LazyServiceHoursNote";
import { translationKey } from "Common/Types/Translator";
import { ServiceHoursOfRecord } from "Common/Utils/ServiceHours";
import ResourceGroupSection from "Common/UI/Components/StatusPage/ResourceGroupSection";
import {
  getPublicResourceGridClassNames,
  PUBLIC_RESOURCE_GRID_COLUMN_AXIS_CLASS_NAME,
  PUBLIC_RESOURCE_GRID_CORNER_CLASS_NAME,
  PUBLIC_RESOURCE_GRID_ROW_AXIS_CLASS_NAME,
  PublicResourceGridClassNames,
} from "Common/UI/Components/StatusPage/PublicResourceGridLayout";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import BadDataException from "Common/Types/Exception/BadDataException";
import UptimeBarTooltipIncident from "Common/Types/Monitor/UptimeBarTooltipIncident";
import UptimeBarTooltipMaintenance from "Common/Types/Monitor/UptimeBarTooltipMaintenance";
import UptimeMaintenanceUtil from "Common/Utils/Uptime/UptimeMaintenanceUtil";
import Color from "Common/Types/Color";
import StatusPageResourceSearchUtil, {
  StatusPageResourceSearchResult,
} from "Common/Utils/StatusPage/ResourceSearch";
import StatusPageLiveRefreshUtil from "../../Utils/LiveRefresh";
import LastUpdated from "../../Components/LiveStatus/LastUpdated";
import ResourceSearchBox from "../../Components/Search/ResourceSearchBox";
import { getStatusTextProps } from "Common/UI/Utils/StatusColorStyle";
import FrozenMonitorResources, {
  NOT_MONITORED_STATUS_COLOR,
} from "Common/Utils/StatusPage/FrozenMonitorResources";
import StatusPageIncidentGrouping, {
  StatusPageIncidentListCards,
  StatusPageIncidentListMode,
} from "Common/Utils/StatusPage/IncidentGrouping";
import StatusPageTimelineEpisodes, {
  TIMELINE_EPISODES_RESPONSE_KEY,
} from "Common/Utils/StatusPage/TimelineEpisodes";
import {
  getEpisodeIncidentIds,
  getEpisodeIncidents,
  readEpisodeIncidentIds,
  readEpisodeIncidents,
  readIncidentListMode,
} from "../../Utils/IncidentGrouping";

// No resource is drawn as Not monitored until the overview says so.
const NO_RESOURCE_IDS: ReadonlySet<string> = new Set<string>();

/*
 * The ids of the resources the overview says the page draws as Not
 * monitored (notMonitoredResourceIds): nothing checks them right now. An
 * answer without the list - an older server's - has none.
 */
const readNotMonitoredResourceIds: (value: unknown) => ReadonlySet<string> = (
  value: unknown,
): ReadonlySet<string> => {
  const ids: Set<string> = new Set<string>();

  if (!Array.isArray(value)) {
    return ids;
  }

  for (const id of value) {
    if (typeof id === "string" && id.trim()) {
      ids.add(id.trim());
    }
  }

  return ids;
};

const tintFromHex: (hex: string, alpha: number) => string = (
  hex: string,
  alpha: number,
): string => {
  const cleaned: string = hex.replace("#", "").trim();
  if (cleaned.length !== 6) {
    return hex;
  }
  const r: number = parseInt(cleaned.substring(0, 2), 16);
  const g: number = parseInt(cleaned.substring(2, 4), 16);
  const b: number = parseInt(cleaned.substring(4, 6), 16);
  if (Number.isNaN(r) || Number.isNaN(g) || Number.isNaN(b)) {
    return hex;
  }
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
};

// The words of the line that says which hours the page's uptime is of.
const UPTIME_DURING_SERVICE_HOURS: string = translationKey(
  "Uptime is measured during service hours: {{hours}}",
);

const Overview: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { t, i18n } = useTranslation();
  // The page's language, for the uptime figures it writes (#8292).
  const pageLanguage: string = i18n.resolvedLanguage || i18n.language || "en";
  /*
   * Back from single sign-on: on to where the visitor was going on this
   * page, which the SSO page kept for this tab and this page alone.
   */
  const signInRedirectPath: string | null = StatusPageUtil.takeSignInRedirect();

  if (signInRedirectPath) {
    Navigation.navigate(new Route(signInRedirectPath));
  }

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);

  /*
   * A status page is read while an incident is running, from a tab that has
   * often been open a while. It therefore refreshes itself and says how old
   * what you are looking at is - see StatusPageLiveRefreshUtil. A refresh that
   * fails leaves the last known status on screen and says so, rather than
   * replacing a page that says "operational" with an error.
   */
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date>(() => {
    return OneUptimeDate.getCurrentDate();
  });

  const [searchQuery, setSearchQuery] = useState<string>("");
  // Keep typing and clearing responsive while React reveals history charts.
  const deferredSearchQuery: string = useDeferredValue(searchQuery);
  const [
    scheduledMaintenanceEventsPublicNotes,
    setScheduledMaintenanceEventsPublicNotes,
  ] = useState<Array<ScheduledMaintenancePublicNote>>([]);
  const [statusPage, setStatusPage] = useState<StatusPage | null>(null);
  // The hours the page's uptime is measured over; null around the clock.
  const [serviceHours, setServiceHours] = useState<ServiceHoursOfRecord | null>(
    null,
  );
  const [
    activeScheduledMaintenanceEvents,
    setActiveScheduledMaintenanceEvents,
  ] = useState<Array<ScheduledMaintenance>>([]);
  const [activeAnnouncements, setActiveAnnouncements] = useState<
    Array<StatusPageAnnouncement>
  >([]);
  const [incidentPublicNotes, setIncidentPublicNotes] = useState<
    Array<IncidentPublicNote>
  >([]);
  const [activeIncidents, setActiveIncidents] = useState<Array<Incident>>([]);
  const [activeEpisodes, setActiveEpisodes] = useState<Array<IncidentEpisode>>(
    [],
  );
  const [episodePublicNotes, setEpisodePublicNotes] = useState<
    Array<IncidentEpisodePublicNote>
  >([]);
  const [episodeStateTimelines, setEpisodeStateTimelines] = useState<
    Array<IncidentEpisodeStateTimeline>
  >([]);
  /*
   * How the page lists its incidents and episodes, and - grouped by
   * episode - the incidents each active episode's card lists
   * (Common/Utils/StatusPage/IncidentGrouping).
   */
  const [incidentListMode, setIncidentListMode] =
    useState<StatusPageIncidentListMode>(StatusPageIncidentListMode.Separate);
  const [activeEpisodeIncidents, setActiveEpisodeIncidents] = useState<
    Dictionary<Array<Incident>>
  >({});
  const [activeEpisodeIncidentIds, setActiveEpisodeIncidentIds] = useState<
    Dictionary<Array<string>>
  >({});
  // The project's incident states: which timeline rows show the resolved check.
  const [incidentStates, setIncidentStates] = useState<Array<IncidentState>>(
    [],
  );
  const [monitorStatusTimelines, setMonitorStatusTimelines] = useState<
    Array<MonitorStatusTimeline>
  >([]);
  /*
   * Server-measured per-day coverage. This, not monitorStatusTimelines, is
   * what the uptime bars are painted from: the timeline rows arrive under a
   * cap that drops history without saying so.
   */
  const [uptimeDailyAggregate, setUptimeDailyAggregate] =
    useState<UptimeDailyAggregate | null>(null);
  /*
   * Server-merged downtime per monitor group, keyed by monitor group id: what
   * a monitor group's uptime percentage is read from, for the same reason.
   * Empty from a server that predates it, and a group then falls back to its
   * rows.
   */
  const [monitorGroupMergedDowntime, setMonitorGroupMergedDowntime] = useState<
    Dictionary<MergedDowntimeTotals>
  >({});
  /*
   * Server-measured day buckets per monitor group: how long the GROUP spent
   * in each status each day - the worst status among its monitors at each
   * instant - so a group's day adds up to at most the day (issue #6697).
   * What a group's bars and uptime percentage are painted from. Empty from
   * a server that predates it, and a group then falls back to its rows.
   */
  const [
    monitorGroupUptimeDailyAggregate,
    setMonitorGroupUptimeDailyAggregate,
  ] = useState<MonitorGroupUptimeDailyAggregate | null>(null);
  const [resourceGroups, setResourceGroups] = useState<Array<StatusPageGroup>>(
    [],
  );
  const [monitorStatuses, setMonitorStatuses] = useState<Array<MonitorStatus>>(
    [],
  );

  const [
    statusPageHistoryChartBarColorRules,
    setStatusPageHistoryChartBarColorRules,
  ] = useState<Array<StatusPageHistoryChartBarColorRule>>([]);

  const [statusPageResources, setStatusPageResources] = useState<
    Array<StatusPageResource>
  >([]);
  const [incidentStateTimelines, setIncidentStateTimelines] = useState<
    Array<IncidentStateTimeline>
  >([]);
  const [
    scheduledMaintenanceStateTimelines,
    setScheduledMaintenanceStateTimelines,
  ] = useState<Array<ScheduledMaintenanceStateTimeline>>([]);
  // The project's states, in their order: what places a state of its own.
  const [scheduledMaintenanceStates, setScheduledMaintenanceStates] = useState<
    Array<ScheduledMaintenanceState>
  >([]);
  /*
   * Clamped to [1, 90] to mirror the server (StatusPageAPI clamps before fetching the
   * timeline). showUptimeHistoryInDays has no server-side validation, so an out-of-range
   * value set via the API would otherwise make this window longer than the fetched data
   * range - and the unfetched days would silently count as uptime in the windowed math.
   */
  const uptimeHistoryDays: number = Math.min(
    Math.max(statusPage?.showUptimeHistoryInDays || 90, 1),
    90,
  );
  /*
   * The history window belongs to the fetched snapshot. Typing must not give
   * every chart new dates or change an uptime reading without new status data.
   */
  const endDate: Date = lastRefreshedAt;
  const startDate: Date = useMemo(() => {
    return OneUptimeDate.getSomeDaysAgoFromDate(endDate, uptimeHistoryDays);
  }, [endDate, uptimeHistoryDays]);

  /*
   * The window and zone the uptime STRIPS are drawn over: the window the
   * server bucketed and the zone it bucketed in, so that every bar is exactly
   * one bucket. See UptimeDailyAggregateUtil.getWindow for why the browser's
   * own startDate / endDate cannot be used here - near a DST change or just
   * after UTC midnight they add a bar in front of or after the buckets, and
   * that bar has nothing to be painted from.
   *
   * With no buckets at all (nothing on the page is a monitor, or a server
   * that predates the aggregate) there is nothing to line up with, and the
   * strips keep the visitor's own days.
   */
  const monitorBucketWindow: { startDate: Date; endDate: Date } | null =
    useMemo(() => {
      return UptimeDailyAggregateUtil.getWindow(uptimeDailyAggregate);
    }, [uptimeDailyAggregate]);
  const monitorGroupBucketWindow: { startDate: Date; endDate: Date } | null =
    useMemo(() => {
      return MonitorGroupUptimeDailyAggregateUtil.getWindow(
        monitorGroupUptimeDailyAggregate,
      );
    }, [monitorGroupUptimeDailyAggregate]);
  /*
   * The monitors' and the monitor groups' buckets are cut together, in the
   * zone the page asked for and on one grid, so one window serves every
   * strip - from whichever has buckets, or the span of both.
   */
  const uptimeBucketWindow: { startDate: Date; endDate: Date } | null =
    useMemo(() => {
      if (!monitorBucketWindow || !monitorGroupBucketWindow) {
        return monitorBucketWindow || monitorGroupBucketWindow;
      }

      return {
        startDate: new Date(
          Math.min(
            monitorBucketWindow.startDate.getTime(),
            monitorGroupBucketWindow.startDate.getTime(),
          ),
        ),
        endDate: new Date(
          Math.max(
            monitorBucketWindow.endDate.getTime(),
            monitorGroupBucketWindow.endDate.getTime(),
          ),
        ),
      };
    }, [monitorBucketWindow, monitorGroupBucketWindow]);
  const uptimeStripStartDate: Date = uptimeBucketWindow?.startDate || startDate;
  const uptimeStripEndDate: Date = uptimeBucketWindow?.endDate || endDate;
  /*
   * The visitor's own zone, which the page asked for, unless the server
   * could not cut days in it and said UTC instead, or the page has service
   * hours: its days are then those of their zone, for every visitor (#1599).
   */
  const uptimeStripTimezone: string | undefined = monitorBucketWindow
    ? UptimeDailyAggregateUtil.getTimezone(uptimeDailyAggregate)
    : monitorGroupBucketWindow
      ? monitorGroupUptimeDailyAggregate?.timezone
      : undefined;
  /*
   * How many bars each strip has, or none on a page that draws no strip:
   * what every list of resources on the page is lined up with.
   */
  const uptimeBarCount: number = useMemo(() => {
    const isAnyStripDrawn: boolean = statusPageResources.some(
      (resource: StatusPageResource): boolean => {
        return Boolean(resource.showStatusHistoryChart);
      },
    );

    if (!isAnyStripDrawn) {
      return 0;
    }

    return DayUptimeGraphUtil.getDays({
      startDate: uptimeStripStartDate,
      endDate: uptimeStripEndDate,
      timezone: uptimeStripTimezone,
    }).length;
  }, [
    statusPageResources,
    uptimeStripStartDate,
    uptimeStripEndDate,
    uptimeStripTimezone,
  ]);
  const [currentStatus, setCurrentStatus] = useState<MonitorStatus | null>(
    null,
  );
  const statusPageId: ObjectID | null = StatusPageUtil.getStatusPageId();

  const [monitorsInGroup, setMonitorsInGroup] = useState<
    Dictionary<Array<ObjectID>>
  >({});

  const [monitorGroupCurrentStatuses, setMonitorGroupCurrentStatuses] =
    useState<Dictionary<ObjectID>>({});

  /*
   * The resources drawn as Not monitored, in gray, in place of a status:
   * a monitor whose monitoring is off or that nothing has checked yet, a
   * monitor group whose monitors all are one or the other. Their status
   * decides no other (FrozenMonitorResources).
   */
  const [notMonitoredResourceIds, setNotMonitoredResourceIds] =
    useState<ReadonlySet<string>>(NO_RESOURCE_IDS);

  /*
   * Of those, the ones nothing has checked yet (issue #8899): they say Not
   * monitored yet. The Operational they hold is only the status every
   * monitor is created in.
   */
  const [notMonitoredYetResourceIds, setNotMonitoredYetResourceIds] =
    useState<ReadonlySet<string>>(NO_RESOURCE_IDS);

  const [timelineIncidents, setTimelineIncidents] = useState<
    Array<UptimeBarTooltipIncident>
  >([]);

  /*
   * The scheduled maintenance of the uptime history: every event the page
   * shows that has started and whose window touches the history's. Listed
   * on its days beside the incidents, and drawn as a band on their bars
   * (UptimeMaintenanceUtil); an event in progress also says "Under
   * maintenance" beside the resources it holds.
   */
  const [timelineMaintenance, setTimelineMaintenance] = useState<
    Array<UptimeBarTooltipMaintenance>
  >([]);

  /*
   * Every level of the hierarchy shows a reading rolled up from its whole
   * subtree, so rendering the page walks the group tree once per group. Both
   * the parent -> children index and the tree itself are therefore built once
   * per payload instead of once per group per render - at the sizes real
   * status pages reach (well over a thousand groups) rebuilding them inline is
   * the difference between a render and a stall.
   */
  const groupTreeIndex: StatusPageGroupTreeIndex = useMemo(() => {
    return StatusPageGroupTreeUtil.buildIndex({
      statusPageGroups: resourceGroups,
    });
  }, [resourceGroups]);

  /*
   * buildTree rather than getRootGroups: a parent pointer written straight to
   * the database can put a group in a cycle, and a cycle has no root, so
   * walking down from the roots would drop those groups off the page
   * entirely. buildTree promotes them to the top level instead - a group
   * nobody can see is worse than a group in the wrong place.
   */
  const groupTree: Array<StatusPageGroupTreeNode> = useMemo(() => {
    return StatusPageGroupTreeUtil.buildTree({
      statusPageGroups: resourceGroups,
      index: groupTreeIndex,
    });
  }, [resourceGroups, groupTreeIndex]);

  StatusPageUtil.checkIfUserHasLoggedIn();

  type LoadPageFunction = (options?: {
    isSilent?: boolean | undefined;
  }) => Promise<void>;

  const loadPage: LoadPageFunction = async (options?: {
    isSilent?: boolean | undefined;
  }): Promise<void> => {
    /*
     * A silent load is a background refresh: it must not blank the page it is
     * refreshing, must not re-run the page's custom JavaScript, and must not
     * turn a transient network failure into an error page.
     */
    const isSilent: boolean = Boolean(options?.isSilent);

    try {
      if (!StatusPageUtil.getStatusPageId()) {
        return;
      }

      if (isSilent) {
        setIsRefreshing(true);
      } else {
        setIsLoading(true);
      }

      const id: ObjectID | null = StatusPageUtil.getStatusPageId();
      if (!id) {
        throw new BadDataException("Status Page ID is required");
      }
      /*
       * Read with GET (Utils/OverviewRead), the first view and every
       * refresh. The first view takes the read the master page started
       * beside the page's settings, where it started one for this page
       * (#12396); every refresh, and a first view it started none for, asks
       * now.
       */
      const readAhead: HTTPResponse<JSONObject> | null = isSilent
        ? null
        : await takeOverviewReadAhead(id);
      const response: HTTPResponse<JSONObject> =
        readAhead || (await readOverview(id));

      if (!response.isSuccess()) {
        throw response;
      }

      if (!response.isSuccess()) {
        throw response;
      }

      const data: JSONObject = response.data;

      const scheduledMaintenanceEventsPublicNotes: Array<ScheduledMaintenancePublicNote> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceEventsPublicNotes"] as JSONArray) || [],
          ScheduledMaintenancePublicNote,
        );
      const activeScheduledMaintenanceEvents: Array<ScheduledMaintenance> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceEvents"] as JSONArray) || [],
          ScheduledMaintenance,
        );
      const activeAnnouncements: Array<StatusPageAnnouncement> =
        BaseModel.fromJSONArray(
          (data["activeAnnouncements"] as JSONArray) || [],
          StatusPageAnnouncement,
        );
      const incidentPublicNotes: Array<IncidentPublicNote> =
        BaseModel.fromJSONArray(
          (data["incidentPublicNotes"] as JSONArray) || [],
          IncidentPublicNote,
        );

      const statusPageHistoryChartBarColorRules: Array<StatusPageHistoryChartBarColorRule> =
        BaseModel.fromJSONArray(
          (data["statusPageHistoryChartBarColorRules"] as JSONArray) || [],
          StatusPageHistoryChartBarColorRule,
        );

      const activeIncidents: Array<Incident> = BaseModel.fromJSONArray(
        (data["activeIncidents"] as JSONArray) || [],
        Incident,
      );

      // Parse episodes data
      const rawEpisodesArray: JSONArray =
        (data["activeEpisodes"] as JSONArray) || [];
      const activeEpisodes: Array<IncidentEpisode> = BaseModel.fromJSONArray(
        rawEpisodesArray,
        IncidentEpisode,
      );

      // Preserve monitors from raw JSON (not part of model schema)
      for (let i: number = 0; i < activeEpisodes.length; i++) {
        const rawEpisode: JSONObject = rawEpisodesArray[i] as JSONObject;
        if (rawEpisode && rawEpisode["monitors"]) {
          (activeEpisodes[i] as any).monitors = rawEpisode["monitors"];
        }
      }

      const episodePublicNotes: Array<IncidentEpisodePublicNote> =
        BaseModel.fromJSONArray(
          (data["episodePublicNotes"] as JSONArray) || [],
          IncidentEpisodePublicNote,
        );

      const episodeStateTimelines: Array<IncidentEpisodeStateTimeline> =
        BaseModel.fromJSONArray(
          (data["episodeStateTimelines"] as JSONArray) || [],
          IncidentEpisodeStateTimeline,
        );

      const incidentStates: Array<IncidentState> = BaseModel.fromJSONArray(
        (data["incidentStates"] as JSONArray) || [],
        IncidentState,
      );

      /*
       * None from this server, which was asked for none (#12393). A server
       * from before sends them, and what its day buckets leave out - a
       * monitor it has none for - is still drawn from them.
       */
      const monitorStatusTimelines: Array<MonitorStatusTimeline> =
        BaseModel.fromJSONArray(
          (data["monitorStatusTimelines"] as JSONArray) || [],
          MonitorStatusTimeline,
        );

      const uptimeDailyAggregate: UptimeDailyAggregate =
        UptimeDailyAggregateUtil.fromJSON(
          data["uptimeDailyAggregate"] as JSONObject,
        );
      const monitorGroupMergedDowntime: Dictionary<MergedDowntimeTotals> =
        MonitorGroupMergedDowntimeUtil.fromJSON(
          data["monitorGroupMergedDowntime"] as JSONObject,
        );
      const monitorGroupUptimeDailyAggregate: MonitorGroupUptimeDailyAggregate =
        MonitorGroupUptimeDailyAggregateUtil.fromJSON(
          data["monitorGroupUptimeDailyAggregate"] as JSONObject,
        );
      const resourceGroups: Array<StatusPageGroup> = BaseModel.fromJSONArray(
        (data["resourceGroups"] as JSONArray) || [],
        StatusPageGroup,
      );
      const monitorStatuses: Array<MonitorStatus> = BaseModel.fromJSONArray(
        (data["monitorStatuses"] as JSONArray) || [],
        MonitorStatus,
      );
      const statusPageResources: Array<StatusPageResource> =
        BaseModel.fromJSONArray(
          (data["statusPageResources"] as JSONArray) || [],
          StatusPageResource,
        );
      const incidentStateTimelines: Array<IncidentStateTimeline> =
        BaseModel.fromJSONArray(
          (data["incidentStateTimelines"] as JSONArray) || [],
          IncidentStateTimeline,
        );

      const statusPage: StatusPage = BaseModel.fromJSONObject(
        (data["statusPage"] as JSONObject) || [],
        StatusPage,
      );

      const scheduledMaintenanceStateTimelines: Array<ScheduledMaintenanceStateTimeline> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceStateTimelines"] as JSONArray) || [],
          ScheduledMaintenanceStateTimeline,
        );

      const scheduledMaintenanceStates: Array<ScheduledMaintenanceState> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceStates"] as JSONArray) || [],
          ScheduledMaintenanceState,
        );

      const monitorsInGroup: Dictionary<Array<ObjectID>> =
        JSONFunctions.deserialize(
          (data["monitorsInGroup"] as JSONObject) || {},
        ) as Dictionary<Array<ObjectID>>;

      const monitorGroupCurrentStatuses: Dictionary<ObjectID> =
        JSONFunctions.deserialize(
          (data["monitorGroupCurrentStatuses"] as JSONObject) || {},
        ) as Dictionary<ObjectID>;

      // Parse timeline incidents for uptime bar tooltips
      const rawTimelineIncidents: Array<Incident> = BaseModel.fromJSONArray(
        (data["timelineIncidents"] as JSONArray) || [],
        Incident,
      );

      const parsedTimelineIncidents: Array<UptimeBarTooltipIncident> =
        rawTimelineIncidents.map((incident: Incident) => {
          return {
            id: incident._id || "",
            title: incident.title || "",
            declaredAt: incident.declaredAt || new Date(),
            incidentSeverity: incident.incidentSeverity
              ? {
                  name: translateStatusName(
                    StateListType.IncidentSeverity,
                    incident.incidentSeverity.name,
                  ),
                  color:
                    incident.incidentSeverity.color || new Color("#000000"),
                }
              : undefined,
            currentIncidentState: incident.currentIncidentState
              ? {
                  name: translateStatusName(
                    StateListType.IncidentState,
                    incident.currentIncidentState.name,
                  ),
                  color:
                    incident.currentIncidentState.color || new Color("#000000"),
                }
              : undefined,
            monitorIds: (incident.monitors || []).map((m: Monitor) => {
              return new ObjectID(m._id?.toString() || "");
            }),
          };
        });

      /*
       * A page that shows episodes but not incidents names no incident: its
       * days list, for each incident of the day, the episode it belongs to
       * (#10767). It said "No incidents" on a day that had them. The server
       * sends these only for such a page.
       */
      const parsedTimelineEpisodes: Array<UptimeBarTooltipIncident> =
        StatusPageTimelineEpisodes.toTooltipIncidents({
          timelineEpisodes: data[TIMELINE_EPISODES_RESPONSE_KEY],
          translateSeverityName: (incidentSeverityName: string): string => {
            return translateStatusName(
              StateListType.IncidentSeverity,
              incidentSeverityName,
            );
          },
          translateStateName: (incidentStateName: string): string => {
            return translateStatusName(
              StateListType.IncidentState,
              incidentStateName,
            );
          },
        });

      /*
       * Named in the page's language, and placed in their lives by the
       * project's states: one in progress is on every day up to now.
       */
      const parsedTimelineMaintenance: Array<UptimeBarTooltipMaintenance> =
        UptimeMaintenanceUtil.fromScheduledMaintenances({
          events: BaseModel.fromJSONArray(
            (data["timelineScheduledMaintenanceEvents"] as JSONArray) || [],
            ScheduledMaintenance,
          ),
          states: scheduledMaintenanceStates,
          translateStateName: (name: string): string => {
            return translateStatusName(
              StateListType.ScheduledMaintenanceState,
              name,
            );
          },
        });

      setTimelineIncidents([
        ...parsedTimelineIncidents,
        ...parsedTimelineEpisodes,
      ]);
      setTimelineMaintenance(parsedTimelineMaintenance);
      setMonitorsInGroup(monitorsInGroup);
      setMonitorGroupCurrentStatuses(monitorGroupCurrentStatuses);
      setNotMonitoredResourceIds(
        readNotMonitoredResourceIds(data["notMonitoredResourceIds"]),
      );
      setNotMonitoredYetResourceIds(
        readNotMonitoredResourceIds(data["notMonitoredYetResourceIds"]),
      );

      setStatusPageHistoryChartBarColorRules(
        statusPageHistoryChartBarColorRules,
      );

      // save data. set()
      setScheduledMaintenanceEventsPublicNotes(
        scheduledMaintenanceEventsPublicNotes,
      );
      setActiveScheduledMaintenanceEvents(activeScheduledMaintenanceEvents);
      setActiveAnnouncements(activeAnnouncements);
      setIncidentPublicNotes(incidentPublicNotes);
      setActiveIncidents(activeIncidents);
      setActiveEpisodes(activeEpisodes);
      setIncidentListMode(readIncidentListMode(data));
      setActiveEpisodeIncidents(readEpisodeIncidents(rawEpisodesArray));
      setActiveEpisodeIncidentIds(readEpisodeIncidentIds(rawEpisodesArray));
      setEpisodePublicNotes(episodePublicNotes);
      setEpisodeStateTimelines(episodeStateTimelines);
      setIncidentStates(incidentStates);
      setMonitorStatusTimelines(monitorStatusTimelines);
      setUptimeDailyAggregate(uptimeDailyAggregate);
      setMonitorGroupMergedDowntime(monitorGroupMergedDowntime);
      setMonitorGroupUptimeDailyAggregate(monitorGroupUptimeDailyAggregate);
      setResourceGroups(resourceGroups);
      setMonitorStatuses(monitorStatuses);
      setStatusPage(statusPage);
      setServiceHours((data["statusPage"] as ServiceHoursOfRecord) || null);
      setStatusPageResources(statusPageResources);
      setIncidentStateTimelines(incidentStateTimelines);
      setScheduledMaintenanceStateTimelines(scheduledMaintenanceStateTimelines);
      setScheduledMaintenanceStates(scheduledMaintenanceStates);

      const overallStatus: MonitorStatus | null = data["overallStatus"]
        ? BaseModel.fromJSONObject(
            (data["overallStatus"] as JSONObject) || {},
            MonitorStatus,
          )
        : null;

      // Parse Data.
      setCurrentStatus(overallStatus);

      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
      setRefreshError(null);
      setIsRefreshing(false);
      setIsLoading(false);

      if (!isSilent) {
        props.onLoadComplete();
      }
    } catch (err) {
      if (err instanceof HTTPErrorResponse) {
        await StatusPageUtil.checkIfTheUserIsAuthenticated(err);
      }

      if (isSilent) {
        /*
         * Keep what is on screen. A visitor watching an incident would rather
         * see a minute-old status marked as such than an error where the
         * status used to be.
         */
        setRefreshError(API.getFriendlyMessage(err));
        setIsRefreshing(false);
        return;
      }

      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  };

  useEffect(() => {
    loadPage().catch((err: Error) => {
      setError(err.message);
    });
  }, [
    StatusPageUtil.getStatusPageId()?.toString() || "",
    StatusPageUtil.isPreviewPage(),
    StatusPageUtil.isPrivateStatusPage(),
  ]);

  /*
   * The background refresh loop.
   *
   * Everything the tick reads lives in a ref rather than in the effect's
   * closure: the effect is mounted once, and a closure over isRefreshing or
   * lastRefreshedAt would keep firing against the values they had at mount.
   */
  const loadPageRef: React.MutableRefObject<LoadPageFunction> =
    useRef<LoadPageFunction>(loadPage);
  loadPageRef.current = loadPage;

  const lastRefreshedAtRef: React.MutableRefObject<Date> =
    useRef<Date>(lastRefreshedAt);
  lastRefreshedAtRef.current = lastRefreshedAt;

  const isBusyRef: React.MutableRefObject<boolean> = useRef<boolean>(false);
  isBusyRef.current = isRefreshing || isLoading;

  const refreshNow: (data: { isSilent: boolean }) => void = (data: {
    isSilent: boolean;
  }): void => {
    loadPageRef.current({ isSilent: data.isSilent }).catch(() => {
      /*
       * loadPage already routed the failure into refreshError or error; this
       * only stops an unhandled rejection from reaching the console of a page
       * whose whole point is to look calm.
       */
    });
  };

  useEffect(() => {
    let isActive: boolean = true;
    let timeoutId: ReturnType<typeof setTimeout> | null = null;
    let targetDelayInMs: number =
      StatusPageLiveRefreshUtil.getJitteredRefreshDelayInMs();

    const clearPendingTimeout: () => void = (): void => {
      if (timeoutId !== null) {
        clearTimeout(timeoutId);
        timeoutId = null;
      }
    };

    const scheduleNextCheck: (delayOverrideMs?: number) => void = (
      delayOverrideMs?: number,
    ): void => {
      if (
        !isActive ||
        (typeof document !== "undefined" &&
          document.visibilityState === "hidden")
      ) {
        return;
      }

      clearPendingTimeout();

      const remainingMs: number =
        delayOverrideMs !== undefined
          ? delayOverrideMs
          : Math.max(
              1000,
              targetDelayInMs -
                Math.max(
                  0,
                  OneUptimeDate.getCurrentDate().getTime() -
                    lastRefreshedAtRef.current.getTime(),
                ),
            );

      timeoutId = setTimeout(() => {
        timeoutId = null;
        considerRefreshing();
      }, remainingMs);
    };

    const considerRefreshing: () => void = (): void => {
      if (!isActive) {
        return;
      }

      /*
       * document.visibilityState is absent in some embedded webviews;
       * treat "cannot tell" as visible rather than as a page that never
       * updates.
       */
      const isDocumentVisible: boolean =
        typeof document === "undefined" ||
        document.visibilityState !== "hidden";

      if (!isDocumentVisible) {
        clearPendingTimeout();
        return;
      }

      const shouldRefresh: boolean = StatusPageLiveRefreshUtil.shouldRefreshNow(
        {
          secondsSinceLastRefresh: StatusPageLiveRefreshUtil.getSecondsSince({
            from: lastRefreshedAtRef.current,
            now: OneUptimeDate.getCurrentDate(),
          }),
          isDocumentVisible,
          isAlreadyRefreshing: isBusyRef.current,
          intervalInSeconds: Math.floor(targetDelayInMs / 1000),
        },
      );

      if (shouldRefresh) {
        // Re-roll jitter each cycle so large outage crowds stay spread out.
        targetDelayInMs =
          StatusPageLiveRefreshUtil.getJitteredRefreshDelayInMs();
        refreshNow({ isSilent: true });
        scheduleNextCheck(targetDelayInMs);
        return;
      }

      scheduleNextCheck();
    };

    scheduleNextCheck();

    document.addEventListener("visibilitychange", considerRefreshing);

    return () => {
      isActive = false;
      clearPendingTimeout();
      document.removeEventListener("visibilitychange", considerRefreshing);
    };
  }, []);

  /*
   * Which resources the visitor is looking for. Memoised on the query and the
   * payload: this walks every resource and every group, and real status pages
   * reach four figures of both, so it must not be redone for a render that
   * changed neither.
   */
  const searchResult: StatusPageResourceSearchResult = useMemo(() => {
    return StatusPageResourceSearchUtil.search({
      query: deferredSearchQuery,
      statusPageResources: statusPageResources,
      statusPageGroups: resourceGroups,
      statusPageGroupTreeIndex: groupTreeIndex,
    });
  }, [
    deferredSearchQuery,
    statusPageResources,
    resourceGroups,
    groupTreeIndex,
  ]);

  type IsResourceVisibleFunction = (resource: StatusPageResource) => boolean;

  const isResourceVisible: IsResourceVisibleFunction = (
    resource: StatusPageResource,
  ): boolean => {
    return StatusPageResourceSearchUtil.isResourceVisible({
      resource: resource,
      result: searchResult,
    });
  };

  /*
   * A group's rolled up status or uptime. Which of the two (or neither) is
   * StatusPageGroupNestingLayoutUtil.getRollupKind's decision; this only reads
   * the numbers it needs and formats the label.
   */
  interface GroupRollup {
    label: string;
    color: string;
  }

  type GetGroupRollupFunction = (data: {
    group: StatusPageGroup;
  }) => GroupRollup | null;

  const groupRollups: Map<StatusPageGroup, GroupRollup | null> = useMemo(() => {
    const groupStatusesById: Map<string, MonitorStatus | null> =
      StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
        statusPageGroups: resourceGroups,
        statusPageResources: statusPageResources,
        monitorStatuses: monitorStatuses,
        monitorGroupCurrentStatuses: monitorGroupCurrentStatuses,
        statusPageGroupTreeIndex: groupTreeIndex,
        notMonitoredResourceIds: notMonitoredResourceIds,
      });

    const getGroupRollup: GetGroupRollupFunction = (data: {
      group: StatusPageGroup;
    }): GroupRollup | null => {
      /*
       * Everything under this group, at any depth. A group with nothing under it
       * reports no rollup at all - see getRollupKind.
       */
      const resourcesInSubtree: Array<StatusPageResource> =
        StatusPageResourceUptimeUtil.getResourcesInStatusPageGroupAndDescendants(
          {
            statusPageGroup: data.group,
            statusPageResources: statusPageResources,
            allStatusPageGroups: resourceGroups,
            statusPageGroupTreeIndex: groupTreeIndex,
          },
        );

      const groupId: string | undefined = data.group._id?.toString();
      const computedGroupStatus: MonitorStatus | null = groupId
        ? groupStatusesById.get(groupId) ?? null
        : null;

      let currentStatus: MonitorStatus;
      if (computedGroupStatus) {
        currentStatus = computedGroupStatus;
      } else {
        currentStatus = new MonitorStatus();
        currentStatus.name = "Operational";
        currentStatus.color = Green;
      }

      // Nothing beneath the group is checked: it has no status to give.
      const isNotMonitored: boolean =
        FrozenMonitorResources.isEveryResourceNotMonitored(
          resourcesInSubtree,
          notMonitoredResourceIds,
        );

      const color: string =
        currentStatus?.color?.toString() || Green.toString();

      const isCurrentlyDown: boolean = Boolean(
        (statusPage?.downtimeMonitorStatuses || []).find(
          (downtimeStatus: MonitorStatus) => {
            return (
              currentStatus?.id?.toString() === downtimeStatus?.id?.toString()
            );
          },
        ),
      );

      const uptimePercent: number | null = data.group.showUptimePercent
        ? StatusPageResourceUptimeUtil.calculateAvgUptimePercentOfStatusPageGroup(
            {
              statusPageGroup: data.group,
              monitorStatusTimelines: monitorStatusTimelines,
              precision:
                data.group.uptimePercentPrecision ||
                UptimePrecision.ONE_DECIMAL,
              downtimeMonitorStatuses:
                statusPage?.downtimeMonitorStatuses || [],
              statusPageResources: statusPageResources,
              monitorsInGroup: monitorsInGroup,
              uptimeWindow: { startDate: startDate, endDate: endDate },
              allStatusPageGroups: resourceGroups,
              statusPageGroupTreeIndex: groupTreeIndex,
              uptimeDailyAggregate: uptimeDailyAggregate,
              monitorGroupMergedDowntime: monitorGroupMergedDowntime,
              monitorGroupUptimeDailyAggregate:
                monitorGroupUptimeDailyAggregate,
            },
          )
        : null;

      const kind: StatusPageGroupRollupKind =
        StatusPageGroupNestingLayoutUtil.getRollupKind({
          showUptimePercent: Boolean(data.group.showUptimePercent),
          showCurrentStatus: Boolean(data.group.showCurrentStatus),
          isCurrentlyDown: isCurrentlyDown,
          uptimePercent: uptimePercent,
          resourceCountInSubtree: resourcesInSubtree.length,
          isNotMonitored: isNotMonitored,
        });

      if (kind === StatusPageGroupRollupKind.NotMonitored) {
        return {
          // Not monitored yet when nothing beneath it has been checked yet.
          label: FrozenMonitorResources.isEveryResourceNotMonitored(
            resourcesInSubtree,
            notMonitoredYetResourceIds,
          )
            ? t("overview.notMonitoredYet")
            : t("overview.notMonitored"),
          color: NOT_MONITORED_STATUS_COLOR.toString(),
        };
      }

      if (kind === StatusPageGroupRollupKind.UptimePercent) {
        return {
          // One phrase, the figure where the reader's language puts it (#8076).
          label: t("overview.uptimePercent", {
            percent:
              uptimePercent === null
                ? EMPTY_VALUE_MARK
                : formatUptimePercentFigure(uptimePercent, pageLanguage),
          }),
          color: color,
        };
      }

      if (kind === StatusPageGroupRollupKind.CurrentStatus) {
        return {
          label:
            translateStatusName(
              StateListType.MonitorStatus,
              currentStatus?.name,
            ) || t("overview.operational"),
          color: color,
        };
      }

      return null;
    };

    return new Map(
      resourceGroups.map((group: StatusPageGroup) => {
        return [group, getGroupRollup({ group })];
      }),
    );
  }, [
    resourceGroups,
    statusPageResources,
    groupTreeIndex,
    monitorStatusTimelines,
    monitorStatuses,
    monitorGroupCurrentStatuses,
    notMonitoredResourceIds,
    notMonitoredYetResourceIds,
    statusPage,
    monitorsInGroup,
    uptimeDailyAggregate,
    monitorGroupMergedDowntime,
    monitorGroupUptimeDailyAggregate,
    startDate,
    endDate,
    t,
  ]);

  /*
   * Every bar in one resource list is drawn over the same window and sits in the
   * same column, so the axis is drawn once under the list instead of once under
   * every resource. Sub groups draw their own, next to their own bars.
   */
  type GetUptimeTimeAxisFunction = (data: {
    statusPageGroup: StatusPageGroup | null;
  }) => ReactElement | null;

  const getUptimeTimeAxis: GetUptimeTimeAxisFunction = (data: {
    statusPageGroup: StatusPageGroup | null;
  }): ReactElement | null => {
    if (
      !StatusPageGroupNestingLayoutUtil.shouldRenderTimeAxis({
        statusPageGroup: data.statusPageGroup,
        statusPageResources: statusPageResources,
      })
    ) {
      return null;
    }

    /*
     * Left to right in every language, as the uptime bars above it run
     * (Components/Monitor/MonitorOverview): the oldest day at the left. Its
     * words are still read from their own side, or a Persian "90 days ago"
     * puts the 90 last.
     */
    return (
      <div
        className={StatusPageGroupNestingLayoutUtil.getTimeAxisClassName()}
        data-testid="uptime-time-axis"
        dir="ltr"
      >
        <span className="shrink-0" dir="auto">
          {t("monitorOverview.daysAgo", {
            days: formatReaderFigure(uptimeHistoryDays, {
              decimals: 0,
              language: pageLanguage,
            }),
          })}
        </span>
        <span aria-hidden="true" className="h-px flex-1 bg-gray-200" />
        <span className="shrink-0">{t("monitorOverview.today")}</span>
      </div>
    );
  };

  /*
   * Search only selects these elements; their timelines, incidents and charts
   * are rebuilt when the payload, history window or language changes.
   */
  const monitorOverviews: Map<
    StatusPageResource,
    Array<ReactElement>
  > = useMemo(() => {
    const overviews: Map<StatusPageResource, Array<ReactElement>> = new Map();

    // A day's maintenance event opens its own page, as an incident does.
    const openScheduledEvent: (maintenanceId: string) => void = (
      maintenanceId: string,
    ): void => {
      Navigation.navigate(
        RouteUtil.populateRouteParams(
          StatusPageUtil.isPreviewPage()
            ? (RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_DETAIL] as Route)
            : (RouteMap[PageMap.SCHEDULED_EVENT_DETAIL] as Route),
          new ObjectID(maintenanceId),
        ),
      );
    };

    for (const resource of statusPageResources) {
      const elements: Array<ReactElement> = [];
      /*
       * Keyed on the resource rather than on a fresh random number, so a
       * resource is not torn down and remounted on every render - that used
       * to throw away an open incident day modal. A resource with no id of
       * its own falls back to its position, and the two branches below are
       * namespaced apart because nothing stops one resource from carrying
       * both a monitor and a monitor group.
       */
      const resourceKey: string =
        resource._id?.toString() || `position-${overviews.size}`;

      const isNotMonitored: boolean = FrozenMonitorResources.isNotMonitored(
        resource,
        notMonitoredResourceIds,
      );

      // Nothing has checked it yet: it says Not monitored yet.
      const isNotMonitoredYet: boolean =
        isNotMonitored &&
        FrozenMonitorResources.isNotMonitored(
          resource,
          notMonitoredYetResourceIds,
        );

      // if it's a monitor

      if (resource.monitor) {
        let currentStatus: MonitorStatus | undefined = monitorStatuses.find(
          (status: MonitorStatus) => {
            return (
              status._id?.toString() ===
              resource.monitor?.currentMonitorStatusId?.toString()
            );
          },
        );

        if (!currentStatus) {
          currentStatus = new MonitorStatus();
          currentStatus.name = t("overview.operational");
          currentStatus.color = Green;
        }

        const monitorId: string = resource.monitor?._id?.toString() || "";

        const monitorIncidents: Array<UptimeBarTooltipIncident> =
          timelineIncidents.filter((incident: UptimeBarTooltipIncident) => {
            return incident.monitorIds.some((id: ObjectID) => {
              return id.toString() === monitorId;
            });
          });

        // The maintenance that holds this resource's monitor.
        const monitorMaintenance: Array<UptimeBarTooltipMaintenance> =
          UptimeMaintenanceUtil.getEventsForMonitors({
            events: timelineMaintenance,
            monitorIds: [monitorId],
          });

        elements.push(
          <MonitorOverview
            key={`monitor-${resourceKey}`}
            monitorName={resource.displayName || resource.monitor?.name || ""}
            statusPageHistoryChartBarColorRules={
              statusPageHistoryChartBarColorRules
            }
            downtimeMonitorStatuses={statusPage?.downtimeMonitorStatuses || []}
            /*
             * Single-monitor resource, so the monitor's own buckets are the
             * resource's reading. A GROUP resource reads its own buckets
             * instead (below): its status at any moment is the worst status
             * among its monitors, and summing per-monitor day buckets would
             * count two monitors down at the same time as twice the downtime.
             */
            uptimeBuckets={UptimeDailyAggregateUtil.getBucketsForMonitor(
              uptimeDailyAggregate,
              resource.monitorId || resource.monitor?.id || "",
            )}
            /*
             * The zone the buckets were cut in - the visitor's own, which the
             * page asks for - so each bar is exactly one bucket. Drawn on any
             * other days, a bucket lands on the wrong bar and today's bar has
             * no bucket at all.
             */
            uptimeTimezone={uptimeStripTimezone}
            monitorStatuses={monitorStatuses}
            description={resource.displayDescription || ""}
            tooltip={resource.displayTooltip || ""}
            currentStatus={currentStatus}
            showUptimePercent={Boolean(resource.showUptimePercent)}
            uptimePrecision={
              resource.uptimePercentPrecision || UptimePrecision.ONE_DECIMAL
            }
            monitorStatusTimeline={StatusPageResourceUptimeUtil.getMonitorStatusTimelineForResource(
              {
                statusPageResource: resource,
                monitorStatusTimelines: monitorStatusTimelines,
                monitorsInGroup: monitorsInGroup,
              },
            )}
            startDate={uptimeStripStartDate}
            endDate={uptimeStripEndDate}
            showHistoryChart={resource.showStatusHistoryChart}
            showCurrentStatus={resource.showCurrentStatus}
            isNotMonitored={isNotMonitored}
            isNotMonitoredYet={isNotMonitoredYet}
            uptimeGraphHeight={8}
            defaultBarColor={statusPage?.defaultBarColor || Green}
            uptimeHistoryDays={uptimeHistoryDays}
            incidents={monitorIncidents}
            maintenanceEvents={monitorMaintenance}
            onMaintenanceClick={openScheduledEvent}
            onIncidentClick={(incidentId: string) => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  StatusPageUtil.isPreviewPage()
                    ? (RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route)
                    : (RouteMap[PageMap.INCIDENT_DETAIL] as Route),
                  new ObjectID(incidentId),
                ),
              );
            }}
          />,
        );
      }

      // if it's a monitor group, then...

      if (resource.monitorGroupId) {
        let currentStatus: MonitorStatus | undefined = monitorStatuses.find(
          (status: MonitorStatus) => {
            return (
              status._id?.toString() ===
              monitorGroupCurrentStatuses[
                resource.monitorGroupId?.toString() || ""
              ]?.toString()
            );
          },
        );

        if (!currentStatus) {
          currentStatus = new MonitorStatus();
          currentStatus.name = t("overview.operational");
          currentStatus.color = Green;
        }

        // Get monitor IDs in this group
        const groupMonitorIds: Array<string> = (
          monitorsInGroup[resource.monitorGroupId?.toString() || ""] || []
        ).map((id: ObjectID) => {
          return id.toString();
        });

        const groupIncidents: Array<UptimeBarTooltipIncident> =
          timelineIncidents.filter((incident: UptimeBarTooltipIncident) => {
            return incident.monitorIds.some((id: ObjectID) => {
              return groupMonitorIds.includes(id.toString());
            });
          });

        // The maintenance that holds any monitor in this group.
        const groupMaintenance: Array<UptimeBarTooltipMaintenance> =
          UptimeMaintenanceUtil.getEventsForMonitors({
            events: timelineMaintenance,
            monitorIds: groupMonitorIds,
          });

        elements.push(
          <MonitorOverview
            key={`monitor-group-${resourceKey}`}
            monitorName={resource.displayName || resource.monitor?.name || ""}
            showUptimePercent={Boolean(resource.showUptimePercent)}
            uptimePrecision={
              resource.uptimePercentPrecision || UptimePrecision.ONE_DECIMAL
            }
            statusPageHistoryChartBarColorRules={
              statusPageHistoryChartBarColorRules
            }
            description={resource.displayDescription || ""}
            tooltip={resource.displayTooltip || ""}
            currentStatus={currentStatus}
            monitorStatusTimeline={StatusPageResourceUptimeUtil.getMonitorStatusTimelineForResource(
              {
                statusPageResource: resource,
                monitorStatusTimelines: monitorStatusTimelines,
                monitorsInGroup: monitorsInGroup,
              },
            )}
            downtimeMonitorStatuses={statusPage?.downtimeMonitorStatuses || []}
            /*
             * The group's own day buckets, measured by the server from every
             * row: how long the GROUP spent in each status each day, the
             * worst status among its monitors at each instant. Its bars and
             * its uptime percentage are painted from them, so a finished day
             * adds up to at most the day, and the percentage is the sum of
             * the days. Its rows are what the page-wide cap left; they paint
             * only a day these do not cover.
             */
            uptimeBuckets={MonitorGroupUptimeDailyAggregateUtil.getBucketsForMonitorGroup(
              monitorGroupUptimeDailyAggregate,
              resource.monitorGroupId?.toString() || "",
            )}
            monitorStatuses={monitorStatuses}
            /*
             * The group's uptime percentage from a server that sends no
             * buckets for it: the time at least one of its monitors was
             * down, merged from every row.
             */
            mergedDowntime={
              monitorGroupMergedDowntime[
                resource.monitorGroupId?.toString() || ""
              ]
            }
            startDate={uptimeStripStartDate}
            endDate={uptimeStripEndDate}
            /*
             * Drawn on the same days as every monitor strip - the visitor's
             * own - so column i is the same day on every row.
             */
            uptimeTimezone={uptimeStripTimezone}
            showHistoryChart={resource.showStatusHistoryChart}
            showCurrentStatus={resource.showCurrentStatus}
            isNotMonitored={isNotMonitored}
            isNotMonitoredYet={isNotMonitoredYet}
            uptimeGraphHeight={8}
            defaultBarColor={statusPage?.defaultBarColor || Green}
            uptimeHistoryDays={uptimeHistoryDays}
            incidents={groupIncidents}
            maintenanceEvents={groupMaintenance}
            onMaintenanceClick={openScheduledEvent}
            onIncidentClick={(incidentId: string) => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  StatusPageUtil.isPreviewPage()
                    ? (RouteMap[PageMap.PREVIEW_INCIDENT_DETAIL] as Route)
                    : (RouteMap[PageMap.INCIDENT_DETAIL] as Route),
                  new ObjectID(incidentId),
                ),
              );
            }}
          />,
        );
      }
      overviews.set(resource, elements);
    }
    return overviews;
  }, [
    statusPageResources,
    monitorStatuses,
    timelineIncidents,
    timelineMaintenance,
    statusPageHistoryChartBarColorRules,
    statusPage,
    monitorStatusTimelines,
    uptimeDailyAggregate,
    monitorGroupMergedDowntime,
    monitorGroupUptimeDailyAggregate,
    monitorsInGroup,
    monitorGroupCurrentStatuses,
    notMonitoredResourceIds,
    notMonitoredYetResourceIds,
    uptimeStripStartDate,
    uptimeStripEndDate,
    uptimeStripTimezone,
    uptimeHistoryDays,
    t,
  ]);

  const overallUptime: number | null = useMemo(() => {
    if (
      !currentStatus?.isOperationalState ||
      !statusPage?.showOverallUptimePercentOnStatusPage
    ) {
      return null;
    }
    return StatusPageResourceUptimeUtil.calculateAvgUptimePercentageOfAllResources(
      {
        monitorStatusTimelines,
        statusPageResources,
        downtimeMonitorStatuses: statusPage.downtimeMonitorStatuses || [],
        precision:
          statusPage.overallUptimePercentPrecision ||
          UptimePrecision.TWO_DECIMAL,
        resourceGroups,
        monitorsInGroup,
        uptimeWindow: { startDate, endDate },
        uptimeDailyAggregate,
        monitorGroupMergedDowntime,
        monitorGroupUptimeDailyAggregate,
      },
    );
  }, [
    currentStatus,
    statusPage,
    monitorStatusTimelines,
    uptimeDailyAggregate,
    monitorGroupMergedDowntime,
    monitorGroupUptimeDailyAggregate,
    statusPageResources,
    resourceGroups,
    monitorsInGroup,
    startDate,
    endDate,
  ]);

  // Whether anything on the page is measured: a percentage, or a history.
  const showsUptime: boolean =
    Boolean(statusPage?.showOverallUptimePercentOnStatusPage) ||
    resourceGroups.some((group: StatusPageGroup): boolean => {
      return Boolean(group.showUptimePercent);
    }) ||
    statusPageResources.some((resource: StatusPageResource): boolean => {
      return Boolean(
        resource.showUptimePercent || resource.showStatusHistoryChart,
      );
    });

  if (isLoading) {
    return (
      <Page>
        <OverviewSkeleton />
      </Page>
    );
  }

  if (error) {
    return (
      <Page>
        <ErrorMessage message={error} />
      </Page>
    );
  }

  type GetMonitorOverviewListInGroupFunction = (
    group: StatusPageGroup | null,
  ) => Array<ReactElement>;

  const getMonitorOverviewListInGroup: GetMonitorOverviewListInGroupFunction = (
    group: StatusPageGroup | null,
  ): Array<ReactElement> => {
    const elements: Array<ReactElement> = [];

    for (const resource of statusPageResources) {
      if (
        (resource.statusPageGroupId &&
          resource.statusPageGroupId.toString() &&
          group &&
          group._id?.toString() &&
          group._id?.toString() === resource.statusPageGroupId.toString()) ||
        (!resource.statusPageGroupId && !group)
      ) {
        // if it's not a monitor or a monitor group, then continue. This should ideally not happen.

        if (!resource.monitor && !resource.monitorGroupId) {
          continue;
        }

        // Filtered out by the search box, if one is running.
        if (!isResourceVisible(resource)) {
          continue;
        }

        elements.push(...(monitorOverviews.get(resource) || []));
      }
    }

    if (elements.length === 0) {
      /*
       * A group with nothing in it yet is not a failure. ErrorMessage plus
       * mb-20 put ~120px of blank space and an error-styled sentence inside an
       * otherwise healthy card.
       */
      elements.push(
        <div
          key="empty"
          className="flex items-center justify-center gap-2 py-6 text-sm text-gray-500"
          data-testid="status-page-group-empty"
        >
          <Icon icon={IconProp.Inbox} className="h-4 w-4 text-gray-400" />
          {searchResult.isActive
            ? t("search.noMatchesInGroup", {
                defaultValue: "No resources here match your search.",
              })
            : t("overview.noResourcesInGroup")}
        </div>,
      );
    }

    return elements;
  };

  type GetCurrentStatusForResourceFunction = (
    resource: StatusPageResource,
  ) => MonitorStatus;

  const getCurrentStatusForResource: GetCurrentStatusForResourceFunction = (
    resource: StatusPageResource,
  ): MonitorStatus => {
    let currentStatus: MonitorStatus | undefined;

    if (resource.monitor) {
      currentStatus = monitorStatuses.find((status: MonitorStatus) => {
        return (
          status._id?.toString() ===
          resource.monitor?.currentMonitorStatusId?.toString()
        );
      });
    } else if (resource.monitorGroupId) {
      currentStatus = monitorStatuses.find((status: MonitorStatus) => {
        return (
          status._id?.toString() ===
          monitorGroupCurrentStatuses[
            resource.monitorGroupId?.toString() || ""
          ]?.toString()
        );
      });
    }

    if (!currentStatus) {
      currentStatus = new MonitorStatus();
      currentStatus.name = t("overview.operational");
      currentStatus.color = Green;
    }

    return currentStatus;
  };

  type GetGridForGroupFunction = (group: StatusPageGroup) => ReactElement;

  /*
   * For a group drawn as a grid (StatusPageGroupNestingLayoutUtil.
   * isDrawnAsGrid), which has a row and a column. A grid group with no rows
   * or no columns yet is drawn as a list instead.
   */
  const getGridForGroup: GetGridForGroupFunction = (
    group: StatusPageGroup,
  ): ReactElement => {
    const rowValues: Array<string> = parseGridAxisValues(group.rowAxisValues);
    const columnValues: Array<string> = parseGridAxisValues(
      group.columnAxisValues,
    );

    /*
     * A matrix where this many columns fit the grid's box, a stack where
     * they would scroll sideways (PublicResourceGridLayout).
     */
    const layout: PublicResourceGridClassNames =
      getPublicResourceGridClassNames(columnValues.length);

    const resourcesInGroup: Array<StatusPageResource> =
      statusPageResources.filter((resource: StatusPageResource) => {
        return (
          resource.statusPageGroupId?.toString() === group._id?.toString() &&
          isResourceVisible(resource)
        );
      });

    type CellContent = {
      resources: Array<StatusPageResource>;
    };

    const cellByRowCol: Record<string, Record<string, CellContent>> = {};
    for (const rowValue of rowValues) {
      cellByRowCol[rowValue] = {};
      for (const colValue of columnValues) {
        cellByRowCol[rowValue]![colValue] = { resources: [] };
      }
    }

    for (const resource of resourcesInGroup) {
      const row: string | undefined = resource.rowAxisValue || undefined;
      const col: string | undefined = resource.columnAxisValue || undefined;

      if (!row || !col) {
        continue;
      }

      if (!cellByRowCol[row] || !cellByRowCol[row]![col]) {
        continue;
      }

      cellByRowCol[row]![col]!.resources.push(resource);
    }

    type CellMeta = {
      isEmpty: boolean;
      color: string | null;
      statusName: string;
      uptimeText: string | null;
      labels: Array<string>;
      resourceCount: number;
    };

    type ComputeCellMetaFunction = (cell: CellContent) => CellMeta;

    const computeCellMeta: ComputeCellMetaFunction = (
      cell: CellContent,
    ): CellMeta => {
      if (cell.resources.length === 0) {
        return {
          isEmpty: true,
          color: null,
          statusName: "",
          uptimeText: null,
          labels: [],
          resourceCount: 0,
        };
      }

      /*
       * Nothing in the cell is checked: it reads Not monitored, in gray,
       * with no uptime - a percentage would speak for a time nothing checks.
       * Not monitored yet, when nothing in it has been checked yet.
       */
      if (
        FrozenMonitorResources.isEveryResourceNotMonitored(
          cell.resources,
          notMonitoredResourceIds,
        )
      ) {
        return {
          isEmpty: false,
          color: NOT_MONITORED_STATUS_COLOR.toString(),
          statusName: FrozenMonitorResources.isEveryResourceNotMonitored(
            cell.resources,
            notMonitoredYetResourceIds,
          )
            ? t("overview.notMonitoredYet")
            : t("overview.notMonitored"),
          uptimeText: null,
          labels: cell.resources.map((resource: StatusPageResource) => {
            return resource.displayName || resource.monitor?.name || "";
          }),
          resourceCount: cell.resources.length,
        };
      }

      // The cell's status comes from the resources in it that are checked.
      const statuses: Array<MonitorStatus> = cell.resources
        .filter((resource: StatusPageResource) => {
          return !FrozenMonitorResources.isNotMonitored(
            resource,
            notMonitoredResourceIds,
          );
        })
        .map((resource: StatusPageResource) => {
          return getCurrentStatusForResource(resource);
        });

      const aggregatedStatus: MonitorStatus =
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: statuses,
          monitorStatuses: monitorStatuses,
          statusAggregation: group.statusAggregation,
          offlineThresholdPercent: group.offlineThresholdPercent,
        });

      const cellColor: string =
        aggregatedStatus.color?.toString() || Green.toString();

      const showUptimePercent: boolean = cell.resources.some(
        (resource: StatusPageResource) => {
          return Boolean(resource.showUptimePercent);
        },
      );

      let uptimePercentText: string | null = null;
      if (showUptimePercent) {
        const uptimePercents: Array<number> = [];
        for (const resource of cell.resources) {
          const percent: number | null =
            StatusPageResourceUptimeUtil.calculateUptimePercentOfResource({
              statusPageResource: resource,
              monitorStatusTimelines: monitorStatusTimelines,
              precision:
                resource.uptimePercentPrecision || UptimePrecision.ONE_DECIMAL,
              downtimeMonitorStatuses:
                statusPage?.downtimeMonitorStatuses || [],
              monitorsInGroup: monitorsInGroup,
              uptimeWindow: { startDate: startDate, endDate: endDate },
              uptimeDailyAggregate: uptimeDailyAggregate,
              monitorGroupMergedDowntime: monitorGroupMergedDowntime,
              monitorGroupUptimeDailyAggregate:
                monitorGroupUptimeDailyAggregate,
            });
          if (percent !== null) {
            uptimePercents.push(percent);
          }
        }
        if (uptimePercents.length > 0) {
          const avg: number =
            uptimePercents.reduce((a: number, b: number) => {
              return a + b;
            }, 0) / uptimePercents.length;
          uptimePercentText = t("overview.uptimePercent", {
            percent: formatUptimePercentFigure(avg, pageLanguage, {
              decimals: 2,
            }),
          });
        }
      }

      const labels: Array<string> = cell.resources.map(
        (resource: StatusPageResource) => {
          return resource.displayName || resource.monitor?.name || "";
        },
      );

      const statusName: string =
        translateStatusName(
          StateListType.MonitorStatus,
          aggregatedStatus?.name,
        ) || t("overview.operational");

      return {
        isEmpty: false,
        color: cellColor,
        statusName,
        uptimeText: uptimePercentText,
        labels,
        resourceCount: cell.resources.length,
      };
    };

    type RenderCellContentFunction = (meta: CellMeta) => ReactElement;

    const renderCellContent: RenderCellContentFunction = (
      meta: CellMeta,
    ): ReactElement => {
      /*
       * A cell with nothing in it: a quiet dash for the eye, and for a
       * screen reader the words the dash stands for. The dash is read as
       * nothing, so a listener heard the column's name in the stack and
       * then the next cell, and a blank cell in the matrix: nothing to tell
       * an empty cell from a status that did not load (#7431).
       */
      if (meta.isEmpty) {
        return (
          <div
            className={layout.cellEmpty}
            data-testid="status-page-grid-cell-empty"
          >
            <span
              className="block w-3 h-0.5 bg-gray-200 rounded-full select-none"
              aria-hidden="true"
            />
            <span className="sr-only">{t("overview.gridCellEmpty")}</span>
          </div>
        );
      }

      const color: string = meta.color!;

      return (
        <div
          className={layout.cellStatus}
          title={meta.labels.join(", ")}
          data-testid="status-page-grid-cell-status"
        >
          <div
            className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full transition-transform group-hover:scale-[1.03]"
            style={{
              /*
               * The card's own surface, nearly opaque, over the cell's tint:
               * white on the light page, the dark card on the dark one.
               */
              backgroundColor:
                "color-mix(in srgb, var(--ou-surface-primary, #ffffff) 85%, transparent)",
              boxShadow: `inset 0 0 0 1px ${tintFromHex(color, 0.25)}`,
            }}
          >
            <span className="relative flex h-2 w-2" aria-hidden="true">
              <span
                className="absolute inline-flex h-full w-full rounded-full opacity-40"
                style={{ backgroundColor: color }}
              />
              <span
                className="relative inline-flex rounded-full h-2 w-2"
                style={{ backgroundColor: color }}
              />
            </span>
            <span
              className="text-xs font-semibold tracking-tight"
              {...getStatusTextProps(color)}
            >
              {meta.statusName}
            </span>
            {meta.resourceCount > 1 && (
              <span
                className="text-xs font-medium tabular-nums opacity-60"
                {...getStatusTextProps(color)}
              >
                ×{formatReaderNumber(meta.resourceCount)}
              </span>
            )}
          </div>
          {meta.uptimeText && (
            <div className="text-xs text-gray-500 font-medium tabular-nums">
              {meta.uptimeText}
            </div>
          )}
        </div>
      );
    };

    const rowAxisDisplay: string =
      group.rowAxisLabel || t("overview.gridRowAxisDefaultLabel");

    type StatBucket = { color: string; count: number; label: string };

    const statBuckets: Map<string, StatBucket> = new Map();
    for (const row of rowValues) {
      for (const col of columnValues) {
        const cell: CellContent = cellByRowCol[row]![col]!;
        const meta: CellMeta = computeCellMeta(cell);
        if (meta.isEmpty) {
          continue;
        }
        const key: string = `${meta.statusName}|${meta.color}`;
        const existing: StatBucket | undefined = statBuckets.get(key);
        if (existing) {
          existing.count += 1;
        } else {
          statBuckets.set(key, {
            color: meta.color!,
            count: 1,
            label: meta.statusName,
          });
        }
      }
    }
    const statEntries: Array<StatBucket> = Array.from(statBuckets.values());

    return (
      <div className="pt-1 pb-1">
        {statEntries.length > 0 && (
          <div className="flex items-center flex-wrap gap-x-4 gap-y-1.5 mb-3 px-1 text-xs">
            {statEntries.map((stat: StatBucket, i: number) => {
              return (
                <div
                  key={`stat-${i}`}
                  className="inline-flex items-center gap-1.5"
                >
                  <span
                    className="w-2 h-2 rounded-full flex-shrink-0"
                    style={{ backgroundColor: stat.color }}
                    aria-hidden="true"
                  />
                  <span className="text-gray-700">
                    <span className="font-semibold tabular-nums">
                      {formatReaderNumber(stat.count)}
                    </span>
                    <span className="text-gray-500 ml-1">{stat.label}</span>
                  </span>
                </div>
              );
            })}
          </div>
        )}
        {/*
         * The grid's box, which its container query measures: a matrix
         * where its columns fit, a stack where they would scroll sideways
         * (PublicResourceGridLayout). The values are the page owner's
         * words, each read the way it is written (IsolatedText).
         */}
        <div
          className={`${layout.grid} rounded-xl border border-gray-200 bg-white overflow-hidden shadow-[0_1px_2px_0_rgba(0,0,0,0.02)]`}
          data-testid="status-page-grid"
        >
          <div className="overflow-x-auto">
            <table className={layout.table}>
              <thead className={layout.head}>
                {group.columnAxisLabel ? (
                  <tr>
                    <th className={PUBLIC_RESOURCE_GRID_CORNER_CLASS_NAME} />
                    <th
                      colSpan={columnValues.length}
                      className={PUBLIC_RESOURCE_GRID_COLUMN_AXIS_CLASS_NAME}
                    >
                      <IsolatedText text={group.columnAxisLabel} />
                    </th>
                  </tr>
                ) : null}
                <tr>
                  <th className={PUBLIC_RESOURCE_GRID_ROW_AXIS_CLASS_NAME}>
                    <IsolatedText text={rowAxisDisplay} />
                  </th>
                  {columnValues.map((col: string, i: number) => {
                    return (
                      <th
                        key={`col-${i}`}
                        scope="col"
                        className={layout.getColumnHeading({
                          isLastColumn: i === columnValues.length - 1,
                        })}
                      >
                        <IsolatedText text={col} />
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <tbody className={layout.body}>
                {rowValues.map((row: string, rowIdx: number) => {
                  const isLast: boolean = rowIdx === rowValues.length - 1;
                  return (
                    <tr key={`row-${rowIdx}`} className={layout.row}>
                      <th
                        scope="row"
                        className={layout.getRowHeading({ isLastRow: isLast })}
                      >
                        <IsolatedText text={row} />
                      </th>
                      {columnValues.map((col: string, colIdx: number) => {
                        const cell: CellContent = cellByRowCol[row]![col]!;
                        const meta: CellMeta = computeCellMeta(cell);
                        const isLastCol: boolean =
                          colIdx === columnValues.length - 1;

                        return (
                          <td
                            key={`cell-${rowIdx}-${colIdx}`}
                            className={layout.getCell({
                              isLastRow: isLast,
                              isLastColumn: isLastCol,
                              isEmpty: meta.isEmpty,
                            })}
                            style={
                              meta.color
                                ? {
                                    backgroundColor: tintFromHex(
                                      meta.color,
                                      0.05,
                                    ),
                                  }
                                : undefined
                            }
                          >
                            {/*
                             * The cell's column, at the start of its tile
                             * when the grid is a stack and its column
                             * heading is not drawn.
                             */}
                            <IsolatedText
                              text={col}
                              className={layout.cellLabel}
                              dataTestId="status-page-grid-cell-label"
                            />
                            {renderCellContent(meta)}
                          </td>
                        );
                      })}
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </div>
      </div>
    );
  };

  /*
   * Groups can be nested (Corporate Unit -> Region -> Market -> Site), so a
   * group renders its own resources first and then each of its sub groups below
   * them. Only the top level is a card: everything under it hangs off a tree
   * rail, because a card inside a card inside a card runs out of horizontal
   * room and wraps four borders around one uptime bar. See
   * StatusPageGroupNestingLayoutUtil for the layout itself.
   */
  type RenderResourceGroupFunction = (data: {
    node: StatusPageGroupTreeNode;
  }) => ReactElement;

  const renderResourceGroup: RenderResourceGroupFunction = (data: {
    node: StatusPageGroupTreeNode;
  }): ReactElement => {
    const group: StatusPageGroup = data.node.group;

    /*
     * Sub groups the search left standing. A group is kept when anything in
     * its subtree matched, so dropping the rest here cannot orphan a match.
     */
    const visibleChildNodes: Array<StatusPageGroupTreeNode> =
      data.node.children.filter((child: StatusPageGroupTreeNode) => {
        return StatusPageResourceSearchUtil.isGroupVisible({
          statusPageGroup: child.group,
          result: searchResult,
        });
      });

    const childGroups: Array<StatusPageGroup> = visibleChildNodes.map(
      (child: StatusPageGroupTreeNode) => {
        return child.group;
      },
    );

    const directResources: Array<StatusPageResource> =
      StatusPageResourceUptimeUtil.getResourcesInStatusPageGroup({
        statusPageGroup: group,
        statusPageResources: statusPageResources,
      });

    /*
     * What this group would actually draw. Counting the unfiltered list here
     * would leave a group whose matches are all in a sub group rendering an
     * empty resource list above them.
     */
    const visibleDirectResources: Array<StatusPageResource> =
      directResources.filter((resource: StatusPageResource) => {
        return isResourceVisible(resource);
      });

    /*
     * A grid group with no rows or no columns yet is drawn as a list group
     * is: its resources, or its empty line. Its visitors cannot add the
     * axes, and an error in their place read as the page failing (#9476).
     */
    const isGrid: boolean =
      StatusPageGroupNestingLayoutUtil.isDrawnAsGrid(group);
    const isGridWithoutAxes: boolean =
      group.viewMode === StatusPageGroupViewMode.Grid && !isGrid;

    const showOwnResources: boolean =
      StatusPageGroupNestingLayoutUtil.shouldRenderOwnResources({
        ownResourceCount: visibleDirectResources.length,
        subGroupCount: visibleChildNodes.length,
      });

    /*
     * `total` rather than `count`: i18next treats a `count` variable as a plural
     * selector and would look for keys that do not exist here.
     */
    let subGroupCountLabel: string | undefined = undefined;

    if (childGroups.length === 1) {
      subGroupCountLabel = t("overview.oneSubGroup", {
        defaultValue: "1 group",
      });
    } else if (childGroups.length > 1) {
      subGroupCountLabel = t("overview.subGroupCount", {
        total: childGroups.length,
        defaultValue: "{{total}} groups",
      });
    }

    const rollup: GroupRollup | null = groupRollups.get(group) || null;

    return (
      <ResourceGroupSection
        key={group._id?.toString() || ""}
        depth={data.node.depth}
        name={group.name || ""}
        description={group.description || undefined}
        subGroupCount={childGroups.length}
        subGroupCountLabel={subGroupCountLabel}
        hasOwnResources={showOwnResources}
        rollupLabel={rollup?.label}
        rollupColor={rollup?.color}
        isInitiallyExpanded={group.isExpandedByDefault}
        /*
         * A match folded inside a collapsed group is indistinguishable from no
         * match at all, so a running search opens the groups it kept.
         */
        autoExpand={searchResult.isActive}
        resourcesElement={
          showOwnResources ? (
            isGrid ? (
              getGridForGroup(group)
            ) : (
              <DayBarsColumn
                barCount={uptimeBarCount}
                className={StatusPageGroupNestingLayoutUtil.getResourceListClassName()}
              >
                {isGridWithoutAxes && StatusPageUtil.isPreviewPage() ? (
                  /*
                   * For the page's owner, on the Dashboard's preview only:
                   * why this grid group is drawn as a list. A quiet note,
                   * not an error - nothing on the page failed, and its
                   * visitors read the list without it.
                   */
                  <div
                    className="flex items-start gap-2 text-sm text-gray-500"
                    data-testid="status-page-grid-axes-not-configured"
                  >
                    <Icon
                      icon={IconProp.Info}
                      className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
                    />
                    <span>{t("overview.gridAxesNotConfigured")}</span>
                  </div>
                ) : (
                  <></>
                )}
                <div className="divide-y divide-gray-100 [&>*:not(:first-child)]:pt-4 [&>*:not(:last-child)]:pb-4 sm:[&>*:not(:first-child)]:pt-5 sm:[&>*:not(:last-child)]:pb-5">
                  {getMonitorOverviewListInGroup(group)}
                </div>
                {getUptimeTimeAxis({ statusPageGroup: group })}
              </DayBarsColumn>
            )
          ) : undefined
        }
        subGroupsElement={
          visibleChildNodes.length > 0 ? (
            <>
              {visibleChildNodes.map((childNode: StatusPageGroupTreeNode) => {
                return renderResourceGroup({ node: childNode });
              })}
            </>
          ) : undefined
        }
      />
    );
  };

  /*
   * The active incidents and episodes the page draws, in its mode: grouped
   * by episode, an active episode's card lists its incidents, which then
   * have no card of their own, and an episode that lists none is not drawn
   * (Common/Utils/StatusPage/IncidentGrouping).
   */
  const isGroupedByEpisode: boolean =
    StatusPageIncidentGrouping.isGroupedByEpisode(incidentListMode);

  const activeCards: StatusPageIncidentListCards<Incident, IncidentEpisode> =
    StatusPageIncidentGrouping.getCards<Incident, IncidentEpisode>({
      mode: incidentListMode,
      incidents: activeIncidents,
      episodes: activeEpisodes,
      getIncidentId: (incident: Incident): string | undefined => {
        return incident.id?.toString() || incident._id;
      },
      getEpisodeIncidentIds: (episode: IncidentEpisode): Array<string> => {
        return getEpisodeIncidentIds(
          activeEpisodeIncidentIds,
          episode.id?.toString() || episode._id,
        );
      },
    });

  type GetActiveIncidentsFunction = () => Array<IncidentGroup>;

  const getActiveIncidents: GetActiveIncidentsFunction =
    (): Array<IncidentGroup> => {
      const groups: Array<IncidentGroup> = [];

      for (const activeIncident of activeCards.incidents) {
        if (!activeIncident.currentIncidentState) {
          //should not happen.
          continue;
        }

        const timelines: Array<IncidentStateTimeline> =
          incidentStateTimelines.filter((timeline: IncidentStateTimeline) => {
            return timeline.incidentId?.toString() === activeIncident._id;
          });

        const group: IncidentGroup = {
          incident: activeIncident,
          incidentState: activeIncident.currentIncidentState,
          incidentResources: statusPageResources,
          publicNotes: incidentPublicNotes.filter(
            (publicNote: IncidentPublicNote) => {
              return publicNote.incidentId?.toString() === activeIncident._id;
            },
          ),
          incidentSeverity: activeIncident.incidentSeverity!,
          incidentStateTimelines: timelines,
          monitorsInGroup: monitorsInGroup,
        };

        groups.push(group);
      }

      return groups;
    };

  type GetActiveEpisodesFunction = () => Array<EpisodeGroup>;

  const getActiveEpisodesGroups: GetActiveEpisodesFunction =
    (): Array<EpisodeGroup> => {
      const groups: Array<EpisodeGroup> = [];

      for (const activeEpisode of activeCards.episodes) {
        if (!activeEpisode.currentIncidentState) {
          // should not happen.
          continue;
        }

        const timelines: Array<IncidentEpisodeStateTimeline> =
          episodeStateTimelines.filter(
            (timeline: IncidentEpisodeStateTimeline) => {
              return (
                timeline.incidentEpisodeId?.toString() === activeEpisode._id
              );
            },
          );

        const group: EpisodeGroup = {
          episode: activeEpisode,
          incidentState: activeEpisode.currentIncidentState,
          episodeResources: statusPageResources,
          publicNotes: episodePublicNotes.filter(
            (publicNote: IncidentEpisodePublicNote) => {
              return (
                publicNote.incidentEpisodeId?.toString() === activeEpisode._id
              );
            },
          ),
          incidentSeverity: activeEpisode.incidentSeverity!,
          episodeStateTimelines: timelines,
          monitorsInGroup: monitorsInGroup,
          incidents: isGroupedByEpisode
            ? getEpisodeIncidents(
                activeEpisodeIncidents,
                activeEpisode.id?.toString() || activeEpisode._id,
              )
            : undefined,
        };

        groups.push(group);
      }

      return groups;
    };

  type GetOngoingScheduledEventsFunction =
    () => Array<ScheduledMaintenanceGroup>;

  const getOngoingScheduledEvents: GetOngoingScheduledEventsFunction =
    (): Array<ScheduledMaintenanceGroup> => {
      const groups: Array<ScheduledMaintenanceGroup> = [];

      for (const activeEvent of activeScheduledMaintenanceEvents) {
        if (!activeEvent.currentScheduledMaintenanceState) {
          //should not happen.
          continue;
        }

        const timelines: Array<ScheduledMaintenanceStateTimeline> =
          scheduledMaintenanceStateTimelines.filter(
            (timeline: ScheduledMaintenanceStateTimeline) => {
              return (
                timeline.scheduledMaintenanceId?.toString() === activeEvent._id
              );
            },
          );

        const group: ScheduledMaintenanceGroup = {
          scheduledMaintenance: activeEvent,
          scheduledMaintenanceState:
            activeEvent.currentScheduledMaintenanceState,
          scheduledEventResources: statusPageResources,
          publicNotes: scheduledMaintenanceEventsPublicNotes.filter(
            (publicNote: ScheduledMaintenancePublicNote) => {
              return (
                publicNote.scheduledMaintenanceId?.toString() ===
                activeEvent._id
              );
            },
          ),
          scheduledMaintenanceStateTimelines: timelines,
          monitorsInGroup: monitorsInGroup,
        };

        groups.push(group);
      }

      return groups;
    };

  const activeIncidentsInIncidentGroup: Array<IncidentGroup> =
    getActiveIncidents();
  const activeEpisodesInEpisodeGroup: Array<EpisodeGroup> =
    getActiveEpisodesGroups();

  /*
   * The active section's cards. Grouped by episode, newest first, an
   * episode beside the incidents of no episode, as the Incidents tab lists
   * them; otherwise the incidents and then the episodes, as before.
   */
  const activeIncidentCards: Array<{
    key: string;
    date: Date;
    element: ReactElement;
  }> = [
    ...activeIncidentsInIncidentGroup.map(
      (incidentGroup: IncidentGroup, i: number) => {
        return {
          key: `incident-${i}`,
          date:
            incidentGroup.incident.declaredAt ||
            (incidentGroup.incident.createdAt as Date | undefined) ||
            OneUptimeDate.getCurrentDate(),
          element: (
            <EventItem
              {...getIncidentEventItem({
                incident: incidentGroup.incident,
                incidentPublicNotes: incidentGroup.publicNotes || [],
                incidentStateTimelines: incidentGroup.incidentStateTimelines,
                incidentStates: incidentStates,
                statusPageResources: incidentGroup.incidentResources,
                monitorsInGroup: incidentGroup.monitorsInGroup,
                isPreviewPage: StatusPageUtil.isPreviewPage(),
                isSummary: true,
              })}
              isDetailItem={false}
              key={`incident-${i}`}
            />
          ),
        };
      },
    ),
    ...activeEpisodesInEpisodeGroup.map(
      (episodeGroup: EpisodeGroup, i: number) => {
        return {
          key: `episode-${i}`,
          date:
            episodeGroup.episode.declaredAt ||
            (episodeGroup.episode.createdAt as Date | undefined) ||
            OneUptimeDate.getCurrentDate(),
          element: (
            <EventItem
              {...getEpisodeEventItem({
                episode: episodeGroup.episode,
                episodePublicNotes: episodeGroup.publicNotes || [],
                episodeStateTimelines: episodeGroup.episodeStateTimelines,
                incidentStates: incidentStates,
                statusPageResources: episodeGroup.episodeResources,
                monitorsInGroup: episodeGroup.monitorsInGroup,
                isPreviewPage: StatusPageUtil.isPreviewPage(),
                isSummary: true,
                statusPageId: statusPageId || undefined,
                incidents: episodeGroup.incidents,
              })}
              isDetailItem={false}
              key={`episode-${i}`}
            />
          ),
        };
      },
    ),
  ];

  if (isGroupedByEpisode) {
    activeIncidentCards.sort((a: { date: Date }, b: { date: Date }): number => {
      return OneUptimeDate.isAfter(a.date, b.date) ? -1 : 1;
    });
  }
  const activeScheduledMaintenanceEventsInScheduledMaintenanceGroup: Array<ScheduledMaintenanceGroup> =
    getOngoingScheduledEvents();

  return (
    <Page>
      {!isLoading && !error ? (
        <div data-testid="status-page-overview">
          {/* Overview Page Description */}
          {statusPage && statusPage.overviewPageDescription && (
            <div
              id="status-page-description"
              className="mb-6 mt-2 max-w-3xl text-[15px] leading-relaxed text-gray-600"
            >
              <MarkdownViewer text={statusPage.overviewPageDescription} />
            </div>
          )}

          {/*
           * A polite live region so a background refresh that changes the
           * overall status announces itself. React leaves the DOM alone when
           * the sentence has not changed, so this stays quiet on the refreshes
           * that change nothing. Kept directly at the top of the overview (above
           * announcements and incidents) so visitors read overall health first.
           */}
          <div role="status" aria-live="polite">
            {currentStatus &&
              statusPageResources.length > 0 &&
              (() => {
                const rawStatusName: string = currentStatus.name || "";
                const statusName: string =
                  translateStatusName(
                    StateListType.MonitorStatus,
                    rawStatusName,
                  ) || rawStatusName;
                const isMaintenance: boolean =
                  rawStatusName.toLowerCase() === "maintenance";
                const bannerKind: StatusHeroBannerKind =
                  currentStatus.isOperationalState
                    ? StatusHeroBannerKind.Operational
                    : isMaintenance
                      ? StatusHeroBannerKind.Maintenance
                      : StatusHeroBannerKind.Degraded;

                let bannerTitle: string;

                if (currentStatus.isOperationalState) {
                  /*
                   * A resource drawn as Not monitored has no status at
                   * all, so the banner speaks for the monitored ones
                   * rather than say all of them are Operational.
                   */
                  bannerTitle =
                    FrozenMonitorResources.isSomeResourceNotMonitored(
                      statusPageResources,
                      notMonitoredResourceIds,
                    )
                      ? t("overview.allMonitoredResourcesAre", {
                          status: statusName,
                        })
                      : t("overview.allResourcesAre", {
                          status: statusName,
                        });
                } else if (isMaintenance) {
                  bannerTitle = t("overview.someResourcesAreUnder", {
                    status: statusName,
                  });
                } else {
                  bannerTitle = t("overview.someResourcesAre", {
                    status: statusName,
                  });
                }

                /*
                 * Live context beneath the headline: how many monitored
                 * services are operating normally or currently impacted, plus
                 * active incident / ongoing maintenance callouts so the hero
                 * communicates real operational state at a glance.
                 */
                let monitoredServiceCount: number = 0;
                let impactedServiceCount: number = 0;

                for (const resource of statusPageResources) {
                  if (!resource.monitor && !resource.monitorGroupId) {
                    continue;
                  }

                  const resourceIdString: string =
                    resource._id?.toString() || "";

                  if (
                    resourceIdString &&
                    notMonitoredResourceIds.has(resourceIdString)
                  ) {
                    continue;
                  }

                  monitoredServiceCount += 1;

                  const statusId: string | undefined = resource.monitor
                    ? resource.monitor.currentMonitorStatusId?.toString()
                    : resource.monitorGroupId
                      ? monitorGroupCurrentStatuses[
                          resource.monitorGroupId.toString()
                        ]?.toString()
                      : undefined;

                  const resourceStatus: MonitorStatus | undefined = statusId
                    ? monitorStatuses.find((status: MonitorStatus) => {
                        return status._id?.toString() === statusId;
                      })
                    : undefined;

                  if (resourceStatus && !resourceStatus.isOperationalState) {
                    impactedServiceCount += 1;
                  }
                }

                const activeIncidentCount: number = activeIncidentCards.length;
                const ongoingMaintenanceCount: number =
                  activeScheduledMaintenanceEventsInScheduledMaintenanceGroup.length;
                const historyDays: number =
                  statusPage?.showUptimeHistoryInDays || 90;

                let heroSubtitle: string | undefined = undefined;
                let heroBadgeText: string | undefined = undefined;
                let heroBadgeHref: string | undefined = undefined;

                if (currentStatus.isOperationalState) {
                  if (monitoredServiceCount === 1) {
                    heroSubtitle = t("overview.heroOneServiceOperational", {
                      defaultValue: "1 service operating normally",
                    });
                  } else if (monitoredServiceCount > 1) {
                    heroSubtitle = t("overview.heroAllServicesOperational", {
                      count: monitoredServiceCount,
                      defaultValue: "All {{count}} services operating normally",
                    });
                  }
                } else {
                  const summaryParts: Array<string> = [];

                  if (impactedServiceCount > 0 && monitoredServiceCount > 0) {
                    summaryParts.push(
                      t("overview.heroImpactedOfTotal", {
                        impacted: impactedServiceCount,
                        total: monitoredServiceCount,
                        defaultValue:
                          "{{impacted}} of {{total}} services impacted",
                      }),
                    );
                  }

                  if (ongoingMaintenanceCount === 1) {
                    summaryParts.push(
                      t("overview.heroOneOngoingMaintenance", {
                        defaultValue: "1 ongoing maintenance",
                      }),
                    );
                  } else if (ongoingMaintenanceCount > 1) {
                    summaryParts.push(
                      t("overview.heroOngoingMaintenanceCount", {
                        count: ongoingMaintenanceCount,
                        defaultValue: "{{count}} ongoing maintenances",
                      }),
                    );
                  }

                  if (summaryParts.length > 0) {
                    heroSubtitle = summaryParts.join(" · ");
                  }

                  if (activeIncidentCount === 1) {
                    heroBadgeText = t("overview.heroOneActiveIncident", {
                      defaultValue: "1 active incident",
                    });
                    heroBadgeHref = "#incidents-list";
                  } else if (activeIncidentCount > 1) {
                    heroBadgeText = t("overview.heroActiveIncidentsCount", {
                      count: activeIncidentCount,
                      defaultValue: "{{count}} active incidents",
                    });
                    heroBadgeHref = "#incidents-list";
                  } else if (ongoingMaintenanceCount === 1) {
                    heroBadgeText = t("overview.heroOneOngoingMaintenance", {
                      defaultValue: "1 ongoing maintenance",
                    });
                    heroBadgeHref = "#scheduled-events-list";
                  } else if (ongoingMaintenanceCount > 1) {
                    heroBadgeText = t("overview.heroOngoingMaintenanceCount", {
                      count: ongoingMaintenanceCount,
                      defaultValue: "{{count}} ongoing maintenances",
                    });
                    heroBadgeHref = "#scheduled-events-list";
                  } else if (impactedServiceCount === 1) {
                    heroBadgeText = t("overview.heroOneServiceImpacted", {
                      defaultValue: "1 service impacted",
                    });
                  } else if (impactedServiceCount > 1) {
                    heroBadgeText = t("overview.heroServicesImpactedCount", {
                      count: impactedServiceCount,
                      defaultValue: "{{count}} services impacted",
                    });
                  }
                }

                /*
                 * No figure when nothing on the page was measured - its
                 * resources not checked yet, say (issue #8960): the
                 * banner used to say 100% then.
                 */
                const uptimeLabel: string | undefined =
                  currentStatus.isOperationalState &&
                  statusPage?.showOverallUptimePercentOnStatusPage &&
                  overallUptime !== null
                    ? t("overview.uptimePercent", {
                        percent: formatUptimePercentFigure(
                          overallUptime,
                          pageLanguage,
                        ),
                      })
                    : undefined;

                const uptimeCaption: string | undefined = uptimeLabel
                  ? t("overview.heroLastDays", {
                      days: historyDays,
                      defaultValue: "Last {{days}} days",
                    })
                  : undefined;

                return (
                  <StatusHeroBanner
                    id="overview-alert"
                    title={bannerTitle}
                    subtitle={heroSubtitle}
                    uptimeLabel={uptimeLabel}
                    uptimeCaption={uptimeCaption}
                    badgeText={heroBadgeText}
                    badgeHref={heroBadgeHref}
                    color={currentStatus.color}
                    kind={bannerKind}
                  />
                );
              })()}
            {/*
             * Nothing on the page is checked right now: there is no overall
             * status to give, so the banner says so, in gray, rather than
             * leaving the page without one.
             */}
            {!currentStatus &&
              FrozenMonitorResources.isEveryResourceNotMonitored(
                statusPageResources,
                notMonitoredResourceIds,
              ) && (
                <StatusHeroBanner
                  id="overview-alert"
                  dataTestId="overview-not-monitored-alert"
                  title={
                    // A page nothing on which has been checked yet says so.
                    FrozenMonitorResources.isEveryResourceNotMonitored(
                      statusPageResources,
                      notMonitoredYetResourceIds,
                    )
                      ? t("overview.noResourcesAreMonitoredYet")
                      : t("overview.noResourcesAreMonitored")
                  }
                  color={NOT_MONITORED_STATUS_COLOR}
                  kind={StatusHeroBannerKind.NotMonitored}
                />
              )}
          </div>

          {/* Load Active Announcements directly beneath the overall status hero */}
          {activeAnnouncements.length > 0 && (
            <div id="announcements-list">
              {activeAnnouncements.map(
                (announcement: StatusPageAnnouncement, i: number) => {
                  return (
                    <EventItem
                      {...getAnnouncementEventItem({
                        announcement,
                        statusPageResources,
                        monitorsInGroup,
                        isPreviewPage: StatusPageUtil.isPreviewPage(),
                        isSummary: true,
                        statusPageId,
                      })}
                      isDetailItem={false}
                      key={i}
                    />
                  );
                },
              )}
            </div>
          )}

          {/*
           * Surface active incidents and ongoing scheduled maintenance directly
           * beneath the overall status banner so visitors immediately see what
           * is impacted during an outage without scrolling past 90-day uptime bars.
           */}
          {(activeIncidentsInIncidentGroup.length > 0 ||
            activeEpisodesInEpisodeGroup.length > 0) && (
            <div id="incidents-list">
              <Section title={t("overview.activeIncidents")} />
              {activeIncidentCards.map(
                (card: { element: ReactElement }): ReactElement => {
                  return card.element;
                },
              )}
            </div>
          )}

          {activeScheduledMaintenanceEventsInScheduledMaintenanceGroup &&
            activeScheduledMaintenanceEventsInScheduledMaintenanceGroup.length >
              0 && (
              <div id="scheduled-events-list">
                <Section title={t("overview.scheduledMaintenanceEvents")} />
                {activeScheduledMaintenanceEventsInScheduledMaintenanceGroup.map(
                  (
                    scheduledEventGroup: ScheduledMaintenanceGroup,
                    i: number,
                  ) => {
                    return (
                      <EventItem
                        key={i}
                        {...getScheduledEventEventItem({
                          scheduledMaintenance:
                            scheduledEventGroup.scheduledMaintenance,
                          scheduledMaintenanceEventsPublicNotes:
                            scheduledEventGroup.publicNotes || [],
                          scheduledMaintenanceStateTimelines:
                            scheduledEventGroup.scheduledMaintenanceStateTimelines,
                          statusPageResources:
                            scheduledEventGroup.scheduledEventResources,
                          monitorsInGroup: scheduledEventGroup.monitorsInGroup,
                          isPreviewPage: StatusPageUtil.isPreviewPage(),
                          isSummary: true,
                          scheduledMaintenanceStates:
                            scheduledMaintenanceStates,
                        })}
                        isDetailItem={false}
                      />
                    );
                  },
                )}
              </div>
            )}

          {(StatusPageGroupNestingLayoutUtil.shouldRenderResourcesSection({
            statusPageResourceCount: statusPageResources.length,
            statusPageGroupCount: resourceGroups.length,
          }) ||
            StatusPageResourceSearchUtil.shouldShowSearch({
              resourceCount: statusPageResources.length,
              groupCount: resourceGroups.length,
            })) && (
            <div
              data-testid="status-page-services-toolbar"
              className="status-page-services-toolbar mt-6 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
            >
              {StatusPageGroupNestingLayoutUtil.shouldRenderResourcesSection({
                statusPageResourceCount: statusPageResources.length,
                statusPageGroupCount: resourceGroups.length,
              }) && (
                <LastUpdated
                  lastRefreshedAt={lastRefreshedAt}
                  isRefreshing={isRefreshing}
                  refreshError={refreshError}
                  className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2 sm:justify-start"
                  onRefreshClick={() => {
                    refreshNow({ isSilent: true });
                  }}
                />
              )}

              {StatusPageResourceSearchUtil.shouldShowSearch({
                resourceCount: statusPageResources.length,
                groupCount: resourceGroups.length,
              }) && (
                <ResourceSearchBox
                  value={searchQuery}
                  onChange={setSearchQuery}
                  matchedCount={searchResult.matchedResourceCount}
                  totalCount={searchResult.totalResourceCount}
                  isPending={searchQuery !== deferredSearchQuery}
                  className="w-full sm:w-72"
                />
              )}
            </div>
          )}

          {/*
           * One line over the resources, for the overall uptime above it and
           * every percentage and bar below (#1599).
           */}
          {showsUptime ? (
            <ServiceHoursNote
              record={serviceHours}
              template={UPTIME_DURING_SERVICE_HOURS}
              className="mt-2"
            />
          ) : (
            <></>
          )}

          {/*
           * Groups on their own are enough to draw this block. Gating it on
           * resources meant a page whose whole group hierarchy was built but
           * whose first monitor had not been added yet rendered nothing.
           */}
          {StatusPageGroupNestingLayoutUtil.shouldRenderResourcesSection({
            statusPageResourceCount: statusPageResources.length,
            statusPageGroupCount: resourceGroups.length,
          }) && (
            <div
              className="status-page-resources-stack mt-5 mb-6 space-y-3 sm:space-y-5"
              aria-busy={searchQuery !== deferredSearchQuery}
            >
              {statusPageResources.filter((resource: StatusPageResource) => {
                return (
                  !resource.statusPageGroupId && isResourceVisible(resource)
                );
              }).length > 0 ? (
                <div
                  className={StatusPageGroupNestingLayoutUtil.getUngroupedResourcesCardClassName()}
                  data-testid="status-page-ungrouped-resources"
                >
                  <DayBarsColumn
                    barCount={uptimeBarCount}
                    className={StatusPageGroupNestingLayoutUtil.getResourceListClassName()}
                  >
                    <div className="divide-y divide-gray-100 [&>*:not(:first-child)]:pt-4 [&>*:not(:last-child)]:pb-4 sm:[&>*:not(:first-child)]:pt-5 sm:[&>*:not(:last-child)]:pb-5">
                      {getMonitorOverviewListInGroup(null)}
                    </div>
                    {getUptimeTimeAxis({ statusPageGroup: null })}
                  </DayBarsColumn>
                </div>
              ) : (
                <></>
              )}
              {groupTree
                .filter((node: StatusPageGroupTreeNode) => {
                  return StatusPageResourceSearchUtil.isGroupVisible({
                    statusPageGroup: node.group,
                    result: searchResult,
                  });
                })
                .map((node: StatusPageGroupTreeNode) => {
                  return renderResourceGroup({ node: node });
                })}

              {/*
               * A search that matched nothing must say so. Without this the
               * page simply lost its resources section, which reads as a
               * broken page rather than as an answer.
               */}
              {searchResult.isActive &&
              searchResult.matchedResourceCount === 0 &&
              searchResult.visibleGroupIds.size === 0 ? (
                <EmptyState
                  id="search-empty-state"
                  icon={IconProp.Search}
                  title={t("search.noResultsTitle", {
                    defaultValue: "No matching resources",
                  })}
                  description={t("search.noResultsDescription", {
                    query: deferredSearchQuery.trim(),
                    defaultValue:
                      'Nothing on this page matches "{{query}}". Try a shorter search.',
                  })}
                />
              ) : (
                <></>
              )}
            </div>
          )}

          {StatusPageGroupNestingLayoutUtil.shouldRenderOverviewEmptyState({
            statusPageResourceCount: statusPageResources.length,
            statusPageGroupCount: resourceGroups.length,
            activeIncidentCount: activeIncidentsInIncidentGroup.length,
            activeEpisodeCount: activeEpisodesInEpisodeGroup.length,
            activeScheduledMaintenanceCount:
              activeScheduledMaintenanceEventsInScheduledMaintenanceGroup.length,
            activeAnnouncementCount: activeAnnouncements.length,
          }) &&
            !isLoading &&
            !error && (
              /*
               * A page with nothing on it says so, without a check mark: it
               * told every visitor "Everything looks great" over an
               * instruction meant for its owner (#9122). The owner reads
               * what to do in the Dashboard's preview, and only there,
               * with a link to the page's Resources in the Dashboard
               * (#9180): by the page's id alone, since the preview knows no
               * project, and the Dashboard opens the page in its own.
               */
              <EmptyState
                id="overview-empty-state"
                icon={IconProp.Squares}
                title={t("overview.noResourcesTitle")}
                description={t("overview.noResourcesDescription")}
                footer={
                  StatusPageUtil.isPreviewPage() ? (
                    <p
                      id="overview-empty-state-owner-note"
                      className="mx-auto max-w-xl rounded-md border border-dashed border-gray-300 px-4 py-3 text-balance text-sm leading-6 text-gray-600"
                    >
                      {t("overview.noResourcesPreviewDescription")}
                      {statusPageId ? (
                        <>
                          {" "}
                          <a
                            id="overview-empty-state-resources-link"
                            href={URL.fromURL(DASHBOARD_URL_OF_PREVIEW)
                              .addRoute(
                                getStatusPageResourcesByIdPath(statusPageId),
                              )
                              .toString()}
                            className="rounded-sm font-medium text-gray-900 underline underline-offset-2 hover:text-gray-700 focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-gray-500"
                          >
                            {t("overview.noResourcesPreviewLink")}
                          </a>
                        </>
                      ) : (
                        <></>
                      )}
                    </p>
                  ) : undefined
                }
              />
            )}
        </div>
      ) : (
        <></>
      )}
    </Page>
  );
};

export default Overview;
