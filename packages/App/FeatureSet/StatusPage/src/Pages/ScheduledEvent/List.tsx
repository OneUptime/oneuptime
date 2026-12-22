import Page from "../../Components/Page/Page";
import Section from "../../Components/Section/Section";
import API from "../../Utils/API";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import {
  HISTORY_WINDOW_WORDS,
  readHistoryInDays,
} from "../../Utils/HistoryWindow";
import PageComponentProps from "../PageComponentProps";
import { getScheduledEventEventItem } from "./Detail";
import { SubscribeToCalendarButton } from "../../Components/MaintenanceCalendar/MaintenanceCalendarButtons";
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
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ComponentProps as EventHistoryDayListComponentProps } from "Common/UI/Components/EventHistoryList/EventHistoryDayList";
import EventHistoryList, {
  ComponentProps as EventHistoryListComponentProps,
} from "Common/UI/Components/EventHistoryList/EventHistoryList";
import { EventListSkeleton } from "../../Components/Skeleton/PageSkeletons";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenancePublicNote from "Common/Models/DatabaseModels/ScheduledMaintenancePublicNote";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import ScheduledMaintenanceStartUtil, {
  ScheduledMaintenancePhaseOfState,
} from "Common/Utils/ScheduledMaintenanceStart";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { Translator } from "Common/Types/Translator";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS } from "Common/Utils/StatusPage/HistoryWindow";
import useAsyncEffect from "use-async-effect";

const Overview: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { t, i18n: i18nInstance } = useTranslation();
  const translator: Translator = useTranslator();

  // How many days of history the server sent: what the page names.
  const [historyInDays, setHistoryInDays] = useState<number>(
    DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [
    scheduledMaintenanceEventsPublicNotes,
    setscheduledMaintenanceEventsPublicNotes,
  ] = useState<Array<ScheduledMaintenancePublicNote>>([]);
  const [scheduledMaintenanceEvents, setscheduledMaintenanceEvents] = useState<
    Array<ScheduledMaintenance>
  >([]);
  const [
    scheduledMaintenanceStateTimelines,
    setscheduledMaintenanceStateTimelines,
  ] = useState<Array<ScheduledMaintenanceStateTimeline>>([]);

  const [ongoingEventsParsedData, setOngoingEventsParsedData] =
    useState<EventHistoryListComponentProps | null>(null);
  const [scheduledEventsParsedData, setScheduledEventsParsedData] =
    useState<EventHistoryListComponentProps | null>(null);
  const [endedEventsParsedData, setEndedEventsParsedData] =
    useState<EventHistoryListComponentProps | null>(null);

  const [statusPageResources, setStatusPageResources] = useState<
    Array<StatusPageResource>
  >([]);

  const [monitorsInGroup, setMonitorsInGroup] = useState<
    Dictionary<Array<ObjectID>>
  >({});

  const [scheduledMaintenanceStates, setScheduledMaintenanceStates] = useState<
    Array<ScheduledMaintenanceState>
  >([]);

  StatusPageUtil.checkIfUserHasLoggedIn();

  type GetEventHistoryFunctionProps = {
    scheduledMaintenanceEvents: ScheduledMaintenance[];
    scheduledMaintenanceEventsPublicNotes: ScheduledMaintenancePublicNote[];
    scheduledMaintenanceStateTimelines: ScheduledMaintenanceStateTimeline[];
    statusPageResources: StatusPageResource[];
    monitorsInGroup: Dictionary<ObjectID[]>;
    scheduledMaintenanceStates: ScheduledMaintenanceState[];
  };

  type GetEventHistoryFunction = (
    data: GetEventHistoryFunctionProps,
  ) => EventHistoryListComponentProps;

  const getEventHistoryListComponentProps: GetEventHistoryFunction = (
    data: GetEventHistoryFunctionProps,
  ): EventHistoryListComponentProps => {
    const {
      scheduledMaintenanceEvents,
      scheduledMaintenanceEventsPublicNotes,
      scheduledMaintenanceStateTimelines,
      statusPageResources,
      monitorsInGroup,
      scheduledMaintenanceStates,
    } = data;

    const eventHistoryListComponentProps: EventHistoryListComponentProps = {
      items: [],
    };

    const days: Dictionary<EventHistoryDayListComponentProps> = {};

    for (const scheduledMaintenance of scheduledMaintenanceEvents) {
      const dayString: string = OneUptimeDate.getDateString(
        scheduledMaintenance.startsAt!,
      );

      if (!days[dayString]) {
        days[dayString] = {
          date: scheduledMaintenance.startsAt!,
          items: [],
        };
      }

      days[dayString]?.items.push(
        getScheduledEventEventItem({
          scheduledMaintenance: scheduledMaintenance,
          scheduledMaintenanceEventsPublicNotes,
          scheduledMaintenanceStateTimelines,
          statusPageResources,
          monitorsInGroup,
          isPreviewPage: Boolean(StatusPageUtil.isPreviewPage()),
          isSummary: true,
          scheduledMaintenanceStates,
        }),
      );
    }

    for (const key in days) {
      eventHistoryListComponentProps.items.push(
        days[key] as EventHistoryDayListComponentProps,
      );
    }
    return eventHistoryListComponentProps;
  };

  useAsyncEffect(async () => {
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
       * Read with GET (#12391): a page for everyone answers with an ETag
       * that the browser, and any cache in front of OneUptime, keeps for a
       * few seconds; a page that is not is answered no-store, kept by none.
       */
      const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
        url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
          `/scheduled-maintenance-events/${id.toString()}`,
        ),
        headers: API.getDefaultHeaders(),
      });

      if (!response.isSuccess()) {
        throw response;
      }
      const data: JSONObject = response.data;

      setHistoryInDays(readHistoryInDays(data));

      const scheduledMaintenanceEventsPublicNotes: Array<ScheduledMaintenancePublicNote> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceEventsPublicNotes"] as JSONArray) || [],
          ScheduledMaintenancePublicNote,
        );
      const scheduledMaintenanceEvents: Array<ScheduledMaintenance> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceEvents"] as JSONArray) || [],
          ScheduledMaintenance,
        );
      const scheduledMaintenanceStateTimelines: Array<ScheduledMaintenanceStateTimeline> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceStateTimelines"] as JSONArray) || [],
          ScheduledMaintenanceStateTimeline,
        );

      const statusPageResources: Array<StatusPageResource> =
        BaseModel.fromJSONArray(
          (data["statusPageResources"] as JSONArray) || [],
          StatusPageResource,
        );

      const monitorsInGroup: Dictionary<Array<ObjectID>> =
        JSONFunctions.deserialize(
          (data["monitorsInGroup"] as JSONObject) || {},
        ) as Dictionary<Array<ObjectID>>;

      const scheduledMaintenanceStates: Array<ScheduledMaintenanceState> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceStates"] as JSONArray) || [],
          ScheduledMaintenanceState,
        );

      setScheduledMaintenanceStates(scheduledMaintenanceStates);
      setStatusPageResources(statusPageResources);
      setMonitorsInGroup(monitorsInGroup);

      // save data. set()
      setscheduledMaintenanceEventsPublicNotes(
        scheduledMaintenanceEventsPublicNotes,
      );
      setscheduledMaintenanceEvents(scheduledMaintenanceEvents);
      setscheduledMaintenanceStateTimelines(scheduledMaintenanceStateTimelines);

      setIsLoading(false);
      props.onLoadComplete();
    } catch (err) {
      if (err instanceof HTTPErrorResponse) {
        await StatusPageUtil.checkIfTheUserIsAuthenticated(err);
      }
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    if (isLoading) {
      // parse data;
      setOngoingEventsParsedData(null);
      setScheduledEventsParsedData(null);
      setEndedEventsParsedData(null);
      return;
    }

    /*
     * Each event in the list of its phase (ScheduledMaintenanceStartUtil):
     * ongoing - in its project's ongoing state, or in a state of the
     * project's own between Ongoing and Ended, such as "Verifying";
     * scheduled - not started yet; ended - over, a state of the project's
     * own after Ended included. An event read without its state is in none.
     */
    const eventsInPhase: (
      phase: ScheduledMaintenancePhaseOfState,
    ) => ScheduledMaintenance[] = (
      phase: ScheduledMaintenancePhaseOfState,
    ): ScheduledMaintenance[] => {
      return scheduledMaintenanceEvents.filter(
        (event: ScheduledMaintenance): boolean => {
          return (
            ScheduledMaintenanceStartUtil.getPhase({
              states: scheduledMaintenanceStates,
              state: event.currentScheduledMaintenanceState,
            }) === phase
          );
        },
      );
    };

    const ongoingEvents: ScheduledMaintenance[] = eventsInPhase(
      ScheduledMaintenancePhaseOfState.InProgress,
    );

    const scheduledEvents: ScheduledMaintenance[] = eventsInPhase(
      ScheduledMaintenancePhaseOfState.NotStarted,
    );

    const endedEvents: ScheduledMaintenance[] = eventsInPhase(
      ScheduledMaintenancePhaseOfState.Over,
    );

    const endedEventProps: EventHistoryListComponentProps =
      getEventHistoryListComponentProps({
        scheduledMaintenanceEvents: endedEvents,
        scheduledMaintenanceEventsPublicNotes,
        scheduledMaintenanceStateTimelines,
        statusPageResources,
        monitorsInGroup,
        scheduledMaintenanceStates,
      });
    const scheduledEventProps: EventHistoryListComponentProps =
      getEventHistoryListComponentProps({
        scheduledMaintenanceEvents: scheduledEvents,
        scheduledMaintenanceEventsPublicNotes,
        scheduledMaintenanceStateTimelines,
        statusPageResources,
        monitorsInGroup,
        scheduledMaintenanceStates,
      });
    const ongoingEventProps: EventHistoryListComponentProps =
      getEventHistoryListComponentProps({
        scheduledMaintenanceEvents: ongoingEvents,
        scheduledMaintenanceEventsPublicNotes,
        scheduledMaintenanceStateTimelines,
        statusPageResources,
        monitorsInGroup,
        scheduledMaintenanceStates,
      });

    setOngoingEventsParsedData(ongoingEventProps);
    setScheduledEventsParsedData(scheduledEventProps);
    setEndedEventsParsedData(endedEventProps);
  }, [isLoading, i18nInstance.resolvedLanguage]);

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
        title={t("scheduledEvents.title")}
        isTitleTranslated={true}
        /*
         * The page's maintenance in a calendar app: beside the title, where
         * a reader looking at what is coming up looks for it.
         */
        headerRight={<SubscribeToCalendarButton />}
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
            title: t("scheduledEvents.title"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_LIST] as Route)
                : (RouteMap[PageMap.SCHEDULED_EVENT_LIST] as Route),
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
      {ongoingEventsParsedData?.items &&
      ongoingEventsParsedData?.items.length > 0 ? (
        <div>
          <Section title={t("scheduledEvents.ongoing")} />

          <EventHistoryList items={ongoingEventsParsedData?.items || []} />
        </div>
      ) : (
        <></>
      )}

      {scheduledEventsParsedData?.items &&
      scheduledEventsParsedData?.items.length > 0 ? (
        <div>
          <Section title={t("scheduledEvents.upcoming")} />

          <EventHistoryList items={scheduledEventsParsedData?.items || []} />
        </div>
      ) : (
        <></>
      )}

      {endedEventsParsedData?.items &&
      endedEventsParsedData?.items.length > 0 ? (
        <div>
          <Section
            title={translator.translatePlural(
              HISTORY_WINDOW_WORDS.completedMaintenance,
              historyInDays,
            )}
          />

          <EventHistoryList items={endedEventsParsedData?.items || []} />
        </div>
      ) : (
        <></>
      )}

      {scheduledMaintenanceEvents.length === 0 ? (
        <EmptyState
          id="scheduled-events-empty-state"
          title={t("scheduledEvents.none")}
          description={translator.translatePlural(
            HISTORY_WINDOW_WORDS.noMaintenance,
            historyInDays,
          )}
          icon={IconProp.Clock}
        />
      ) : (
        <></>
      )}
    </>,
  );
};

export default Overview;
