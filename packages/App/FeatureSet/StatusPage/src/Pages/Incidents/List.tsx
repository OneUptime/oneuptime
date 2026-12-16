import Page from "../../Components/Page/Page";
import Section from "../../Components/Section/Section";
import API from "../../Utils/API";
import getAffectedResourceLabel from "../../Utils/AffectedResourceLabel";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import {
  HISTORY_WINDOW_WORDS,
  readHistoryInDays,
} from "../../Utils/HistoryWindow";
import PageComponentProps from "../PageComponentProps";
import { getIncidentEventItem, getEpisodeEventItem } from "./Detail";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ComponentProps as EventHistoryDayListComponentProps } from "Common/UI/Components/EventHistoryList/EventHistoryDayList";
import EventHistoryList, {
  ComponentProps as EventHistoryListComponentProps,
} from "Common/UI/Components/EventHistoryList/EventHistoryList";
import { ComponentProps as EventItemComponentProps } from "Common/UI/Components/EventItem/EventItem";
import Icon from "Common/UI/Components/Icon/Icon";
import { EventListSkeleton } from "../../Components/Skeleton/PageSkeletons";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentPublicNote from "Common/Models/DatabaseModels/IncidentPublicNote";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { StateListType } from "Common/Utils/StateOrder";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodePublicNote from "Common/Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentEpisodeStateTimeline from "Common/Models/DatabaseModels/IncidentEpisodeStateTimeline";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { Translator } from "Common/Types/Translator";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS } from "Common/Utils/StatusPage/HistoryWindow";
import StatusPageIncidentGrouping, {
  StatusPageIncidentListCards,
  StatusPageIncidentListMode,
} from "Common/Utils/StatusPage/IncidentGrouping";
import {
  getEpisodeIncidentIds,
  getEpisodeIncidents,
  readEpisodeIncidentIds,
  readEpisodeIncidents,
  readIncidentListMode,
} from "../../Utils/IncidentGrouping";
import useAsyncEffect from "use-async-effect";
import { Location, useLocation } from "react-router-dom";

/*
 * The cards the list draws, in the page's mode (Common/Utils/StatusPage/
 * IncidentGrouping): grouped by episode, an incident an episode card lists
 * has no card of its own, and an episode that lists none is not drawn.
 */
const getListCards: (data: {
  mode: StatusPageIncidentListMode;
  incidents: Array<Incident>;
  episodes: Array<IncidentEpisode>;
  episodeIncidentIds: Dictionary<Array<string>>;
}) => StatusPageIncidentListCards<Incident, IncidentEpisode> = (data: {
  mode: StatusPageIncidentListMode;
  incidents: Array<Incident>;
  episodes: Array<IncidentEpisode>;
  episodeIncidentIds: Dictionary<Array<string>>;
}): StatusPageIncidentListCards<Incident, IncidentEpisode> => {
  return StatusPageIncidentGrouping.getCards<Incident, IncidentEpisode>({
    mode: data.mode,
    incidents: data.incidents,
    episodes: data.episodes,
    getIncidentId: (incident: Incident): string | undefined => {
      return incident.id?.toString() || incident._id;
    },
    getEpisodeIncidentIds: (episode: IncidentEpisode): Array<string> => {
      return getEpisodeIncidentIds(
        data.episodeIncidentIds,
        episode.id?.toString() || episode._id,
      );
    },
  });
};

// The episodes the tab lists when the page's episodes read is refused or fails: none.
const noEpisodes: () => JSONObject = (): JSONObject => {
  return {
    episodes: [],
    episodePublicNotes: [],
    episodeStateTimelines: [],
    incidentStates: [],
    statusPageResources: [],
    monitorsInGroup: {},
  };
};

export const RESOLVED_INCIDENTS_PAGE_SIZE: number = 10;

// Event item with date, searchable text, and affected resource ids for filtering
interface EventWithDate {
  date: Date;
  eventItem: EventItemComponentProps;
  isResolved: boolean;
  searchableText: string;
  resourceIds: Array<string>;
}

const getMatchingResourceIds: (data: {
  monitorIds: Array<string | undefined>;
  statusPageResources: Array<StatusPageResource>;
  monitorsInGroup: Dictionary<Array<ObjectID>>;
}) => Array<string> = (data: {
  monitorIds: Array<string | undefined>;
  statusPageResources: Array<StatusPageResource>;
  monitorsInGroup: Dictionary<Array<ObjectID>>;
}): Array<string> => {
  const matchedIds: Set<string> = new Set<string>();

  for (const resource of data.statusPageResources) {
    const resourceId: string | undefined =
      resource.id?.toString() || resource._id?.toString();

    if (!resourceId) {
      continue;
    }

    if (
      resource.monitorId &&
      data.monitorIds.includes(resource.monitorId.toString())
    ) {
      matchedIds.add(resourceId);
      continue;
    }

    if (resource.monitorGroupId) {
      const groupMonitorIds: Array<ObjectID> =
        data.monitorsInGroup[resource.monitorGroupId.toString()] || [];
      const overlaps: boolean = groupMonitorIds.some((monitorId: ObjectID) => {
        return data.monitorIds.some((eventMonitorId: string | undefined) => {
          return eventMonitorId?.toString() === monitorId.toString();
        });
      });

      if (overlaps) {
        matchedIds.add(resourceId);
      }
    }
  }

  return Array.from(matchedIds);
};

const Overview: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { t, i18n: i18nInstance } = useTranslation();
  const location: Location = useLocation();
  const category: string | null = new URLSearchParams(location.search).get(
    "category",
  );
  const translator: Translator = useTranslator();
  const searchInputRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [statusPageResources, setStatusPageResources] = useState<
    Array<StatusPageResource>
  >([]);
  const [incidentPublicNotes, setIncidentPublicNotes] = useState<
    Array<IncidentPublicNote>
  >([]);
  const [incidents, setIncidents] = useState<Array<Incident>>([]);
  const [incidentStateTimelines, setIncidentStateTimelines] = useState<
    Array<IncidentStateTimeline>
  >([]);

  // Episode state
  const [episodes, setEpisodes] = useState<Array<IncidentEpisode>>([]);
  const [episodePublicNotes, setEpisodePublicNotes] = useState<
    Array<IncidentEpisodePublicNote>
  >([]);
  const [episodeStateTimelines, setEpisodeStateTimelines] = useState<
    Array<IncidentEpisodeStateTimeline>
  >([]);

  // How the page lists them, and the incidents each episode card lists.
  const [incidentListMode, setIncidentListMode] =
    useState<StatusPageIncidentListMode>(StatusPageIncidentListMode.Separate);
  const [episodeIncidents, setEpisodeIncidents] = useState<
    Dictionary<Array<Incident>>
  >({});
  const [episodeIncidentIds, setEpisodeIncidentIds] = useState<
    Dictionary<Array<string>>
  >({});

  const [allActiveEvents, setAllActiveEvents] = useState<Array<EventWithDate>>(
    [],
  );
  const [allResolvedEvents, setAllResolvedEvents] = useState<
    Array<EventWithDate>
  >([]);
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [selectedResourceId, setSelectedResourceId] = useState<string>("");
  const [visibleResolvedCount, setVisibleResolvedCount] = useState<number>(
    RESOLVED_INCIDENTS_PAGE_SIZE,
  );

  const [monitorsInGroup, setMonitorsInGroup] = useState<
    Dictionary<Array<ObjectID>>
  >({});

  const [incidentStates, setIncidentStates] = useState<Array<IncidentState>>(
    [],
  );

  const [hasEvents, setHasEvents] = useState<boolean>(false);

  // How many days of incidents the server sent: what the page names.
  const [historyInDays, setHistoryInDays] = useState<number>(
    DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS,
  );
  const [selectedCategory, setSelectedCategory] = useState<{
    publicName: string;
    publicDescription?: string | undefined;
  } | null>(null);
  const requestNumber: React.MutableRefObject<number> = React.useRef<number>(0);

  StatusPageUtil.checkIfUserHasLoggedIn();

  useAsyncEffect(async () => {
    const thisRequest: number = ++requestNumber.current;
    try {
      if (!StatusPageUtil.getStatusPageId()) {
        return;
      }
      setIsLoading(true);

      const id: ObjectID | null = StatusPageUtil.getStatusPageId();
      if (!id) {
        throw new BadDataException("Status Page ID is required");
      }

      /*
       * The page's incidents and its episodes, read at once (#12505): neither
       * read needs the other's answer, so the tab waits for one round trip,
       * not two in a row. Each is read with GET (#12391): a page for everyone
       * answers with an ETag that the browser, and any cache in front of
       * OneUptime, keeps for a few seconds; a page that is not is answered
       * no-store, kept by none.
       */
      setError(null);
      setSelectedCategory(null);
      const incidentsUrl: URL = URL.fromString(
        STATUS_PAGE_API_URL.toString(),
      ).addRoute(`/incidents/${id.toString()}`);
      if (category) {
        incidentsUrl.addQueryParam("category", category);
      }
      const incidentsRead: Promise<HTTPResponse<JSONObject>> =
        API.get<JSONObject>({
          url: incidentsUrl,
          headers: API.getDefaultHeaders(),
        });

      /*
       * The episodes read is refused on a page that has episodes turned off,
       * and fails the tab in no case: the tab then lists none.
       */
      const episodesRead: Promise<JSONObject> = category
        ? Promise.resolve(noEpisodes())
        : API.get<JSONObject>({
            url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
              `/episodes/${id.toString()}`,
            ),
            headers: API.getDefaultHeaders(),
          })
            .then((episodesResponse: HTTPResponse<JSONObject>): JSONObject => {
              return episodesResponse.isSuccess()
                ? episodesResponse.data
                : noEpisodes();
            })
            .catch((): JSONObject => {
              return noEpisodes();
            });

      const incidentsResponse: HTTPResponse<JSONObject> = await incidentsRead;
      const episodesData: JSONObject = await episodesRead;

      if (!incidentsResponse.isSuccess()) {
        throw incidentsResponse;
      }

      if (thisRequest !== requestNumber.current) {
        return;
      }

      const incidentsData: JSONObject = incidentsResponse.data;
      const categoryRows: Array<JSONObject> = Array.isArray(
        incidentsData["incidentCategories"],
      )
        ? (incidentsData["incidentCategories"] as Array<JSONObject>)
        : [];
      const currentCategory: JSONObject | undefined = categoryRows.find(
        (item: JSONObject): boolean => {
          return item["_id"] === category;
        },
      );
      if (
        currentCategory &&
        typeof currentCategory["publicName"] === "string"
      ) {
        setSelectedCategory({
          publicName: currentCategory["publicName"],
          publicDescription:
            typeof currentCategory["publicDescription"] === "string"
              ? currentCategory["publicDescription"]
              : undefined,
        });
      }

      setHistoryInDays(readHistoryInDays(incidentsData));

      // Parse incidents data
      const incidentPublicNotes: Array<IncidentPublicNote> =
        BaseModel.fromJSONArray(
          (incidentsData["incidentPublicNotes"] as JSONArray) || [],
          IncidentPublicNote,
        );
      const incidents: Array<Incident> = BaseModel.fromJSONArray(
        (incidentsData["incidents"] as JSONArray) || [],
        Incident,
      );
      const statusPageResources: Array<StatusPageResource> =
        BaseModel.fromJSONArray(
          (incidentsData["statusPageResources"] as JSONArray) || [],
          StatusPageResource,
        );
      const incidentStateTimelines: Array<IncidentStateTimeline> =
        BaseModel.fromJSONArray(
          (incidentsData["incidentStateTimelines"] as JSONArray) || [],
          IncidentStateTimeline,
        );

      const monitorsInGroup: Dictionary<Array<ObjectID>> =
        JSONFunctions.deserialize(
          (incidentsData["monitorsInGroup"] as JSONObject) || {},
        ) as Dictionary<Array<ObjectID>>;

      const incidentStates: Array<IncidentState> = BaseModel.fromJSONArray(
        (incidentsData["incidentStates"] as JSONArray) || [],
        IncidentState,
      );

      // Parse episodes data
      const rawEpisodesArray: JSONArray =
        (episodesData["episodes"] as JSONArray) || [];
      const episodes: Array<IncidentEpisode> = BaseModel.fromJSONArray(
        rawEpisodesArray,
        IncidentEpisode,
      );

      // Preserve monitors from raw JSON (not part of model schema)
      for (let i: number = 0; i < episodes.length; i++) {
        const rawEpisode: JSONObject = rawEpisodesArray[i] as JSONObject;
        if (rawEpisode && rawEpisode["monitors"]) {
          (episodes[i] as any).monitors = rawEpisode["monitors"];
        }
      }

      const episodePublicNotes: Array<IncidentEpisodePublicNote> =
        BaseModel.fromJSONArray(
          (episodesData["episodePublicNotes"] as JSONArray) || [],
          IncidentEpisodePublicNote,
        );
      const episodeStateTimelines: Array<IncidentEpisodeStateTimeline> =
        BaseModel.fromJSONArray(
          (episodesData["episodeStateTimelines"] as JSONArray) || [],
          IncidentEpisodeStateTimeline,
        );

      setMonitorsInGroup(monitorsInGroup);
      setIncidentStates(incidentStates);

      // save incident data
      setIncidentPublicNotes(incidentPublicNotes);
      setIncidents(incidents);
      setStatusPageResources(statusPageResources);
      setIncidentStateTimelines(incidentStateTimelines);

      // save episode data
      setEpisodes(episodes);
      setEpisodePublicNotes(episodePublicNotes);
      setEpisodeStateTimelines(episodeStateTimelines);

      const mode: StatusPageIncidentListMode = category
        ? StatusPageIncidentListMode.Separate
        : readIncidentListMode(incidentsData, episodesData);
      const incidentsOfEpisodes: Dictionary<Array<Incident>> =
        readEpisodeIncidents(rawEpisodesArray);
      const incidentIdsOfEpisodes: Dictionary<Array<string>> =
        readEpisodeIncidentIds(rawEpisodesArray);

      setIncidentListMode(mode);
      setEpisodeIncidents(incidentsOfEpisodes);
      setEpisodeIncidentIds(incidentIdsOfEpisodes);

      const cards: StatusPageIncidentListCards<Incident, IncidentEpisode> =
        getListCards({
          mode: mode,
          incidents: incidents,
          episodes: episodes,
          episodeIncidentIds: incidentIdsOfEpisodes,
        });

      setHasEvents(cards.incidents.length > 0 || cards.episodes.length > 0);

      setIsLoading(false);
      props.onLoadComplete();
    } catch (err) {
      if (thisRequest !== requestNumber.current) {
        return;
      }
      if (err instanceof HTTPErrorResponse) {
        await StatusPageUtil.checkIfTheUserIsAuthenticated(err);
      }
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  }, [category]);

  type GetEventHistoryListComponentProps = (
    events: Array<EventWithDate>,
  ) => EventHistoryListComponentProps;

  const getEventHistoryListComponentProps: GetEventHistoryListComponentProps = (
    events: Array<EventWithDate>,
  ): EventHistoryListComponentProps => {
    const eventHistoryListComponentProps: EventHistoryListComponentProps = {
      items: [],
    };

    const days: Dictionary<EventHistoryDayListComponentProps> = {};

    for (const event of events) {
      const dayString: string = OneUptimeDate.getDateString(event.date);

      if (!days[dayString]) {
        days[dayString] = {
          date: event.date,
          items: [],
        };
      }

      days[dayString]?.items.push(event.eventItem);
    }

    for (const key in days) {
      eventHistoryListComponentProps.items.push(
        days[key] as EventHistoryDayListComponentProps,
      );
    }

    return eventHistoryListComponentProps;
  };

  useEffect(() => {
    if (isLoading) {
      // parse data;
      setAllActiveEvents([]);
      setAllResolvedEvents([]);
      return;
    }

    /*
     * Where the project's resolved state sits: an incident or episode in it,
     * or in a state placed after it, is resolved (Common/Utils/ResolvedState).
     */
    const resolvedIncidentStateOrder: number =
      ResolvedStateUtil.getResolvedOrder({
        list: StateListType.IncidentState,
        states: incidentStates,
      }) || 0;

    // Build combined events list with incidents and episodes
    const allEvents: Array<EventWithDate> = [];

    const cards: StatusPageIncidentListCards<Incident, IncidentEpisode> =
      getListCards({
        mode: incidentListMode,
        incidents: incidents,
        episodes: episodes,
        episodeIncidentIds: episodeIncidentIds,
      });

    // Add incidents
    for (const incident of cards.incidents) {
      const incidentDate: Date =
        incident.declaredAt ||
        (incident.createdAt as Date | undefined) ||
        OneUptimeDate.getCurrentDate();

      const isResolved: boolean =
        (incident.currentIncidentState?.order || 0) >=
        resolvedIncidentStateOrder;

      const incidentId: string | undefined =
        incident.id?.toString() || incident._id?.toString();
      const monitorIds: Array<string | undefined> =
        incident.monitors?.map((monitor: Monitor) => {
          return monitor._id?.toString() || monitor.id?.toString();
        }) || [];
      const resourceIds: Array<string> = getMatchingResourceIds({
        monitorIds,
        statusPageResources,
        monitorsInGroup,
      });
      const eventItem: EventItemComponentProps = getIncidentEventItem({
        incident,
        incidentPublicNotes,
        incidentStateTimelines,
        incidentStates,
        statusPageResources,
        monitorsInGroup,
        isPreviewPage: StatusPageUtil.isPreviewPage(),
        isSummary: true,
      });
      const notesText: Array<string> = incidentPublicNotes
        .filter((note: IncidentPublicNote) => {
          return note.incidentId?.toString() === incidentId && note.note;
        })
        .map((note: IncidentPublicNote) => {
          return note.note || "";
        });

      allEvents.push({
        date: incidentDate,
        eventItem,
        isResolved,
        resourceIds,
        searchableText: [
          incident.title || "",
          incident.description || "",
          ...(eventItem.eventResourcesAffected || []),
          ...notesText,
        ]
          .join(" ")
          .toLowerCase(),
      });
    }

    // Add episodes
    for (const episode of cards.episodes) {
      const episodeDate: Date =
        episode.declaredAt ||
        (episode.createdAt as Date | undefined) ||
        OneUptimeDate.getCurrentDate();

      const isResolved: boolean =
        (episode.currentIncidentState?.order || 0) >=
        resolvedIncidentStateOrder;

      const episodeId: string | undefined =
        episode.id?.toString() || episode._id?.toString();
      const episodeMonitors: Array<{ _id?: string }> =
        (episode as any).monitors || [];
      const monitorIds: Array<string | undefined> = episodeMonitors.map(
        (monitor: { _id?: string }) => {
          return monitor._id;
        },
      );
      const resourceIds: Array<string> = getMatchingResourceIds({
        monitorIds,
        statusPageResources,
        monitorsInGroup,
      });
      const eventItem: EventItemComponentProps = getEpisodeEventItem({
        episode,
        episodePublicNotes,
        episodeStateTimelines,
        incidentStates,
        statusPageResources,
        monitorsInGroup,
        isPreviewPage: StatusPageUtil.isPreviewPage(),
        isSummary: true,
        statusPageId: StatusPageUtil.getStatusPageId() || undefined,
        // Grouped by episode, its card lists its incidents.
        incidents: StatusPageIncidentGrouping.isGroupedByEpisode(
          incidentListMode,
        )
          ? getEpisodeIncidents(
              episodeIncidents,
              episode.id?.toString() || episode._id,
            )
          : undefined,
      });
      const notesText: Array<string> = episodePublicNotes
        .filter((note: IncidentEpisodePublicNote) => {
          return note.incidentEpisodeId?.toString() === episodeId && note.note;
        })
        .map((note: IncidentEpisodePublicNote) => {
          return note.note || "";
        });

      allEvents.push({
        date: episodeDate,
        eventItem,
        isResolved,
        resourceIds,
        searchableText: [
          episode.title || "",
          episode.description || "",
          ...(eventItem.eventResourcesAffected || []),
          ...notesText,
        ]
          .join(" ")
          .toLowerCase(),
      });
    }

    // Sort by date descending
    allEvents.sort((a: EventWithDate, b: EventWithDate) => {
      return OneUptimeDate.isAfter(a.date, b.date) ? -1 : 1;
    });

    const activeEvents: Array<EventWithDate> = allEvents.filter(
      (event: EventWithDate) => {
        return !event.isResolved;
      },
    );

    const resolvedEvents: Array<EventWithDate> = allEvents.filter(
      (event: EventWithDate) => {
        return event.isResolved;
      },
    );

    setAllActiveEvents(activeEvents);
    setAllResolvedEvents(resolvedEvents);
  }, [isLoading, i18nInstance.resolvedLanguage]);

  const normalizedQuery: string = searchQuery.trim().toLowerCase();
  const isFiltered: boolean =
    normalizedQuery.length > 0 || selectedResourceId.length > 0;

  const resourceFilterOptions: Array<DropdownOption> = useMemo(() => {
    const options: Array<DropdownOption> = [
      {
        value: "",
        label: t("incidents.allResources"),
        isUserContent: true,
        isInPageDirection: true,
      },
    ];

    for (const resource of statusPageResources) {
      const resourceId: string | undefined =
        resource.id?.toString() || resource._id?.toString();

      if (!resourceId) {
        continue;
      }

      options.push({
        value: resourceId,
        label: getAffectedResourceLabel(resource),
        isUserContent: true,
      });
    }

    return options;
  }, [statusPageResources, i18nInstance.resolvedLanguage]);

  const selectedResourceOption: DropdownOption | undefined =
    resourceFilterOptions.find((option: DropdownOption) => {
      return String(option.value) === selectedResourceId;
    }) || resourceFilterOptions[0];

  const matchesFilters: (event: EventWithDate) => boolean = (
    event: EventWithDate,
  ): boolean => {
    if (selectedResourceId && !event.resourceIds.includes(selectedResourceId)) {
      return false;
    }

    if (normalizedQuery && !event.searchableText.includes(normalizedQuery)) {
      return false;
    }

    return true;
  };

  const filteredActiveEvents: Array<EventWithDate> = useMemo(() => {
    return allActiveEvents.filter(matchesFilters);
  }, [allActiveEvents, selectedResourceId, normalizedQuery]);

  const filteredResolvedEvents: Array<EventWithDate> = useMemo(() => {
    return allResolvedEvents.filter(matchesFilters);
  }, [allResolvedEvents, selectedResourceId, normalizedQuery]);

  const visibleResolvedEvents: Array<EventWithDate> = useMemo(() => {
    return filteredResolvedEvents.slice(0, visibleResolvedCount);
  }, [filteredResolvedEvents, visibleResolvedCount]);

  const parsedActiveEventsData: EventHistoryListComponentProps = useMemo(() => {
    return getEventHistoryListComponentProps(filteredActiveEvents);
  }, [filteredActiveEvents]);

  const parsedResolvedEventsData: EventHistoryListComponentProps =
    useMemo(() => {
      return getEventHistoryListComponentProps(visibleResolvedEvents);
    }, [visibleResolvedEvents]);

  const hasMoreResolvedEvents: boolean =
    filteredResolvedEvents.length > visibleResolvedEvents.length;

  const clearFilters: () => void = (): void => {
    setSearchQuery("");
    setSelectedResourceId("");
    setVisibleResolvedCount(RESOLVED_INCIDENTS_PAGE_SIZE);
  };

  type RenderPageFunction = (pageContent: ReactElement) => ReactElement;

  /*
   * The page chrome — title and breadcrumbs — comes from static translations,
   * not from the request, so render it immediately and swap only the body
   * between the loading skeleton, an error and the real content. Returning a
   * bare loader instead used to blank the whole page and drag the footer up
   * into the middle of the viewport until the data arrived.
   */
  const renderPage: RenderPageFunction = (
    pageContent: ReactElement,
  ): ReactElement => {
    return (
      <Page
        title={t("incidents.title")}
        isTitleTranslated={true}
        breadcrumbLinks={[
          {
            title: t("nav.overview"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_OVERVIEW] as Route)
                : (RouteMap[PageMap.OVERVIEW] as Route),
            ),
          },
          {
            title: t("incidents.title"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_INCIDENT_LIST] as Route)
                : (RouteMap[PageMap.INCIDENT_LIST] as Route),
            ),
          },
        ]}
      >
        {pageContent}
      </Page>
    );
  };

  if (isLoading) {
    return renderPage(<EventListSkeleton />);
  }

  if (error) {
    return renderPage(<ErrorMessage message={error} />);
  }

  return renderPage(
    <>
      {selectedCategory && (
        <section className="mb-5">
          <h2 className="text-lg font-semibold">
            {selectedCategory.publicName}
          </h2>
          {selectedCategory.publicDescription && (
            <p className="mt-1 text-sm text-gray-600 dark:text-gray-300">
              {selectedCategory.publicDescription}
            </p>
          )}
        </section>
      )}
      {hasEvents ? (
        <div
          className="mb-6 flex flex-col gap-3 sm:flex-row sm:items-center"
          data-testid="incidents-filter-bar"
        >
          <div className="relative flex-1" role="search">
            <span className="pointer-events-none absolute inset-y-0 left-0 flex items-center pl-3">
              <Icon icon={IconProp.Search} className="h-4 w-4 text-gray-500" />
            </span>
            <input
              ref={searchInputRef}
              type="search"
              value={searchQuery}
              aria-label={t("incidents.searchLabel")}
              placeholder={t("incidents.searchPlaceholder")}
              data-testid="incidents-search-input"
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                setSearchQuery(event.target.value);
                setVisibleResolvedCount(RESOLVED_INCIDENTS_PAGE_SIZE);
              }}
              onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>) => {
                if (event.key === "Escape" && searchQuery.trim().length > 0) {
                  event.preventDefault();
                  setSearchQuery("");
                  setVisibleResolvedCount(RESOLVED_INCIDENTS_PAGE_SIZE);
                }
              }}
              className="block h-[38px] w-full rounded-lg border border-gray-200 bg-white py-2 pl-10 pr-10 text-sm text-gray-900 shadow-sm placeholder:text-gray-400 hover:border-gray-300 focus:border-gray-500 focus:outline-none focus:ring-1 focus:ring-gray-500 [&::-webkit-search-cancel-button]:appearance-none"
            />
            {searchQuery.trim().length > 0 ? (
              <button
                type="button"
                data-testid="incidents-search-clear"
                aria-label={t("search.clear")}
                onClick={() => {
                  setSearchQuery("");
                  setVisibleResolvedCount(RESOLVED_INCIDENTS_PAGE_SIZE);
                  searchInputRef.current?.focus();
                }}
                className="absolute inset-y-0 right-0 flex items-center pr-3 text-gray-500 transition-colors hover:text-gray-700 focus:outline-none focus-visible:text-gray-900"
              >
                <Icon icon={IconProp.Close} className="h-4 w-4" />
              </button>
            ) : null}
          </div>
          {statusPageResources.length > 0 ? (
            <div className="w-full sm:w-64">
              <Dropdown
                options={resourceFilterOptions}
                value={selectedResourceOption}
                placeholder={t("incidents.allResources")}
                isPlaceholderTranslated={true}
                ariaLabel={t("incidents.filterByResourceLabel")}
                isAriaLabelTranslated={true}
                isClearable={Boolean(selectedResourceId)}
                dataTestId="incidents-resource-filter"
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  const nextValue: string =
                    typeof value === "string" ? value : "";
                  setSelectedResourceId(nextValue);
                  setVisibleResolvedCount(RESOLVED_INCIDENTS_PAGE_SIZE);
                }}
              />
            </div>
          ) : null}
          {isFiltered ? (
            <div className="flex-none">
              <Button
                title={t("incidents.clearFilters")}
                isTitleTranslated={true}
                buttonStyle={ButtonStyleType.OUTLINE}
                dataTestId="incidents-clear-filters"
                onClick={clearFilters}
              />
            </div>
          ) : null}
        </div>
      ) : null}

      {parsedActiveEventsData.items.length > 0 ? (
        <div>
          <Section title={t("incidents.active")} />

          <EventHistoryList items={parsedActiveEventsData.items} />
        </div>
      ) : (
        <></>
      )}

      {parsedResolvedEventsData.items.length > 0 ? (
        <div>
          <Section
            title={translator.translatePlural(
              HISTORY_WINDOW_WORDS.resolvedIncidents,
              historyInDays,
            )}
          />

          <EventHistoryList items={parsedResolvedEventsData.items} />

          {filteredResolvedEvents.length > RESOLVED_INCIDENTS_PAGE_SIZE ? (
            <div
              className="mt-6 flex flex-col items-center gap-3"
              data-testid="incidents-pagination"
            >
              <p
                className="text-sm text-gray-500"
                data-testid="incidents-showing-count"
              >
                {t("incidents.showingCount", {
                  shown: visibleResolvedEvents.length,
                  total: filteredResolvedEvents.length,
                })}
              </p>
              {hasMoreResolvedEvents ? (
                <Button
                  title={t("incidents.loadOlder")}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  dataTestId="incidents-load-older"
                  onClick={() => {
                    setVisibleResolvedCount((prev: number) => {
                      return prev + RESOLVED_INCIDENTS_PAGE_SIZE;
                    });
                  }}
                />
              ) : null}
            </div>
          ) : null}
        </div>
      ) : (
        <></>
      )}

      {hasEvents &&
      isFiltered &&
      parsedActiveEventsData.items.length === 0 &&
      parsedResolvedEventsData.items.length === 0 ? (
        <EmptyState
          id={"incidents-filtered-empty-state"}
          title={t("incidents.noMatchingTitle")}
          description={t("incidents.noMatchingDescription")}
          icon={IconProp.Search}
          footer={
            <Button
              title={t("incidents.clearFilters")}
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.OUTLINE}
              dataTestId="incidents-empty-clear-filters"
              onClick={clearFilters}
            />
          }
        />
      ) : (
        <></>
      )}

      {!hasEvents ? (
        <EmptyState
          id={"incidents-empty-state"}
          title={translator.translatePlural(
            HISTORY_WINDOW_WORDS.noIncidents,
            historyInDays,
          )}
          description={t("incidents.noneDescription")}
          icon={IconProp.Calendar}
        />
      ) : (
        <></>
      )}
    </>,
  );
};

export default Overview;
