import Page from "../../Components/Page/Page";
import API from "../../Utils/API";
import getAffectedResourceLabel from "../../Utils/AffectedResourceLabel";
import { STATUS_PAGE_API_URL } from "../../Utils/Config";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import StatusPageUtil from "../../Utils/StatusPage";
import PageComponentProps from "../PageComponentProps";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { Gray500, Green, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import EventItem, {
  ComponentProps as EventItemComponentProps,
  TimelineAttachment,
  TimelineItem,
  TimelineItemType,
} from "Common/UI/Components/EventItem/EventItem";
import { EventDetailSkeleton } from "../../Components/Skeleton/PageSkeletons";
import Navigation from "Common/UI/Utils/Navigation";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenancePublicNote from "Common/Models/DatabaseModels/ScheduledMaintenancePublicNote";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import ScheduledMaintenanceStartUtil, {
  ScheduledMaintenancePhaseOfState,
} from "Common/Utils/ScheduledMaintenanceStart";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import { getResourcesAffectedByMonitors } from "Common/Types/StatusPage/StatusPageAffectedResources";
import { StatusPageApiRoute } from "Common/ServiceRoute";
import FileModel from "Common/Models/DatabaseModels/File";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import i18n from "../../Utils/i18n";
import { AddEventToCalendarButton } from "../../Components/MaintenanceCalendar/MaintenanceCalendarButtons";
import { translateStatusName } from "../../Utils/StatusTranslation";
import { StateListType } from "Common/Utils/StateOrder";
import useAsyncEffect from "use-async-effect";

export type GetScheduledEventEventItemFunctionProps = {
  scheduledMaintenance: ScheduledMaintenance;
  scheduledMaintenanceEventsPublicNotes: Array<ScheduledMaintenancePublicNote>;
  scheduledMaintenanceStateTimelines: Array<ScheduledMaintenanceStateTimeline>;
  statusPageResources: Array<StatusPageResource>;
  monitorsInGroup: Dictionary<Array<ObjectID>>;
  isPreviewPage: boolean;
  isSummary: boolean;
  /*
   * The project's states, in their order: what places a state of the
   * project's own, so one between Ongoing and Ended ("Verifying") shows as
   * in progress, as Ongoing does (ScheduledMaintenanceStartUtil).
   */
  scheduledMaintenanceStates?: Array<ScheduledMaintenanceState> | undefined;
};

export type GetScheduledEventEventItemFunction = (
  props: GetScheduledEventEventItemFunctionProps,
) => EventItemComponentProps;

/*
 * The icon of a state change on the event's timeline, by where the state it
 * moved into sits (Common/Utils/ScheduledMaintenanceStart): a clock while
 * the event has not started - Scheduled, or a state of the project's own
 * before Ongoing, such as "Confirmed"; the work icon while it is in
 * progress; a check once it is complete - Completed, or a state of the
 * project's own after it; an arrow when it is over but not complete yet -
 * Ended, or "Reviewing" between Ended and Completed.
 */
export const getStateChangeIcon: (data: {
  states: Array<ScheduledMaintenanceState>;
  state: ScheduledMaintenanceState;
}) => IconProp = (data: {
  states: Array<ScheduledMaintenanceState>;
  state: ScheduledMaintenanceState;
}): IconProp => {
  if (ScheduledMaintenanceStartUtil.isInProgress(data)) {
    return IconProp.Settings;
  }

  if (ScheduledMaintenanceStartUtil.isComplete(data)) {
    return IconProp.CheckCircle;
  }

  if (!ScheduledMaintenanceStartUtil.hasStarted(data)) {
    return IconProp.Clock;
  }

  return IconProp.ArrowCircleRight;
};

export const getScheduledEventEventItem: GetScheduledEventEventItemFunction = (
  props: GetScheduledEventEventItemFunctionProps,
): EventItemComponentProps => {
  const {
    scheduledMaintenance,
    scheduledMaintenanceEventsPublicNotes,
    scheduledMaintenanceStateTimelines,
    statusPageResources,
    monitorsInGroup,
    isPreviewPage,
    isSummary,
  } = props;

  const scheduledMaintenanceStates: Array<ScheduledMaintenanceState> =
    props.scheduledMaintenanceStates || [];
  /// get timeline.

  let currentStateStatus: string = scheduledMaintenance
    .currentScheduledMaintenanceState?.name
    ? translateStatusName(
        StateListType.ScheduledMaintenanceState,
        scheduledMaintenance.currentScheduledMaintenanceState.name,
      )
    : "";
  let currentStatusColor: Color =
    scheduledMaintenance.currentScheduledMaintenanceState?.color || Green;
  let latestStateTimelineDate: Date | null = null;

  const timeline: Array<TimelineItem> = [];

  const statusPageId: ObjectID | null = StatusPageUtil.getStatusPageId();
  const statusPageIdString: string | null = statusPageId
    ? statusPageId.toString()
    : null;
  const scheduledMaintenanceIdString: string | null = scheduledMaintenance.id
    ? scheduledMaintenance.id.toString()
    : scheduledMaintenance._id
      ? scheduledMaintenance._id.toString()
      : null;

  if (isSummary) {
    // If this is summary then reverse the order so we show the latest first
    scheduledMaintenanceEventsPublicNotes.sort(
      (
        a: ScheduledMaintenancePublicNote,
        b: ScheduledMaintenancePublicNote,
      ) => {
        return OneUptimeDate.isAfter(a.postedAt!, b.postedAt!) === false
          ? 1
          : -1;
      },
    );

    scheduledMaintenanceStateTimelines.sort(
      (
        a: ScheduledMaintenanceStateTimeline,
        b: ScheduledMaintenanceStateTimeline,
      ) => {
        const aDate: Date = a.startsAt || a.createdAt!;
        const bDate: Date = b.startsAt || b.createdAt!;
        return OneUptimeDate.isAfter(aDate, bDate) === false ? 1 : -1;
      },
    );
  }

  for (const scheduledMaintenancePublicNote of scheduledMaintenanceEventsPublicNotes) {
    if (
      scheduledMaintenancePublicNote.scheduledMaintenanceId?.toString() ===
        scheduledMaintenance.id?.toString() &&
      scheduledMaintenancePublicNote?.note
    ) {
      const noteIdString: string | null = scheduledMaintenancePublicNote.id
        ? scheduledMaintenancePublicNote.id.toString()
        : scheduledMaintenancePublicNote._id
          ? scheduledMaintenancePublicNote._id.toString()
          : null;

      const attachments: Array<TimelineAttachment> =
        statusPageIdString && scheduledMaintenanceIdString && noteIdString
          ? (scheduledMaintenancePublicNote.attachments || [])
              .map((attachment: FileModel) => {
                const attachmentId: string | null = attachment.id
                  ? attachment.id.toString()
                  : attachment._id
                    ? attachment._id.toString()
                    : null;

                if (!attachmentId) {
                  return null;
                }

                const downloadRoute: Route = Route.fromString(
                  StatusPageApiRoute.toString(),
                ).addRoute(
                  `/scheduled-maintenance-public-note/attachment/${statusPageIdString}/${scheduledMaintenanceIdString}/${noteIdString}/${attachmentId}`,
                );

                return {
                  name: attachment.name || "Attachment",
                  downloadUrl: downloadRoute.toString(),
                };
              })
              .filter(
                (
                  attachment: TimelineAttachment | null,
                ): attachment is TimelineAttachment => {
                  return Boolean(attachment);
                },
              )
          : [];

      timeline.push({
        note: scheduledMaintenancePublicNote?.note || "",
        date: scheduledMaintenancePublicNote?.postedAt as Date,
        type: TimelineItemType.Note,
        icon: IconProp.Chat,
        iconColor: Gray500,
        ...(attachments.length > 0
          ? {
              attachments,
            }
          : {}),
      });

      if (isSummary) {
        break;
      }
    }
  }

  for (const scheduledMaintenanceEventstateTimeline of scheduledMaintenanceStateTimelines) {
    if (
      scheduledMaintenanceEventstateTimeline.scheduledMaintenanceId?.toString() ===
        scheduledMaintenance.id?.toString() &&
      scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState
    ) {
      timeline.push({
        state: scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState,
        stateDisplayName: translateStatusName(
          StateListType.ScheduledMaintenanceState,
          scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState.name,
        ),
        date:
          scheduledMaintenanceEventstateTimeline?.startsAt ||
          (scheduledMaintenanceEventstateTimeline?.createdAt as Date),
        type: TimelineItemType.StateChange,
        icon: getStateChangeIcon({
          states: scheduledMaintenanceStates,
          state:
            scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState,
        }),
        iconColor:
          scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState
            .color || Gray500,
      });

      const timelineDate: Date =
        scheduledMaintenanceEventstateTimeline?.startsAt ||
        (scheduledMaintenanceEventstateTimeline?.createdAt as Date);

      if (
        !scheduledMaintenance.currentScheduledMaintenanceState?.name &&
        (!latestStateTimelineDate ||
          OneUptimeDate.isAfter(timelineDate, latestStateTimelineDate))
      ) {
        latestStateTimelineDate = timelineDate;
        currentStateStatus = translateStatusName(
          StateListType.ScheduledMaintenanceState,
          scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState
            ?.name,
        );
        currentStatusColor =
          scheduledMaintenanceEventstateTimeline.scheduledMaintenanceState
            ?.color || Green;
      }

      if (isSummary) {
        break;
      }
    }
  }

  timeline.sort((a: TimelineItem, b: TimelineItem) => {
    return OneUptimeDate.isAfter(a.date, b.date) === true ? 1 : -1;
  });

  /*
   * The page's resources the event's monitors reach - the resources that are
   * one of them, then the groups that hold one - by the names the page gives
   * them. The page's maintenance calendar names them by the same rule
   * (StatusPageAffectedResources).
   */
  const namesOfResources: Array<StatusPageResource> =
    getResourcesAffectedByMonitors({
      monitorIds: (scheduledMaintenance.monitors || []).map(
        (monitor: Monitor): string | undefined => {
          return monitor.id?.toString();
        },
      ),
      statusPageResources: statusPageResources,
      monitorsInGroup: monitorsInGroup,
    });

  return {
    eventTitle: scheduledMaintenance.title || "",
    eventDescription: scheduledMaintenance.description,
    eventTimeline: timeline,
    eventType: i18n.t("scheduledEvents.scheduledMaintenance"),
    eventResourcesAffected: namesOfResources.map((i: StatusPageResource) => {
      return getAffectedResourceLabel(i);
    }),
    eventViewRoute: !isSummary
      ? undefined
      : RouteUtil.populateRouteParams(
          isPreviewPage
            ? (RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_DETAIL] as Route)
            : (RouteMap[PageMap.SCHEDULED_EVENT_DETAIL] as Route),
          scheduledMaintenance.id!,
        ),
    isDetailItem: !isSummary,
    /*
     * A private page serves its attachments behind the reader's session,
     * whose access cookie lapses while the page sits open, so a click
     * refreshes the session before the file loads. Public pages keep plain
     * links.
     */
    attachmentRefreshSession: StatusPageUtil.isPrivateStatusPage()
      ? (): Promise<boolean> => {
          return API.refreshSession();
        }
      : undefined,
    currentStatus: currentStateStatus,
    currentStatusColor: currentStatusColor,
    eventTypeColor: Yellow,
    eventSecondDescription: scheduledMaintenance.startsAt
      ? // One sentence, the date where the reader's language puts it (#8076).
        i18n.t("scheduledEvents.scheduledAtTime", {
          time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            scheduledMaintenance.startsAt!,
          ),
        })
      : "",
    labels:
      scheduledMaintenance.labels?.map((label: Label) => {
        return {
          name: label.name!,
          color: label.color!,
        };
      }) || [],
  };
};

const Overview: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const { t, i18n: i18nInstance } = useTranslation();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [
    scheduledMaintenanceEventsPublicNotes,
    setscheduledMaintenanceEventsPublicNotes,
  ] = useState<Array<ScheduledMaintenancePublicNote>>([]);
  const [scheduledMaintenanceEvent, setscheduledMaintenanceEvent] =
    useState<ScheduledMaintenance | null>(null);
  const [
    scheduledMaintenanceStateTimelines,
    setscheduledMaintenanceStateTimelines,
  ] = useState<Array<ScheduledMaintenanceStateTimeline>>([]);
  const [parsedData, setParsedData] = useState<EventItemComponentProps | null>(
    null,
  );

  const [monitorsInGroup, setMonitorsInGroup] = useState<
    Dictionary<Array<ObjectID>>
  >({});

  const [statusPageResources, setStatusPageResources] = useState<
    Array<StatusPageResource>
  >([]);

  const [scheduledMaintenanceStates, setScheduledMaintenanceStates] = useState<
    Array<ScheduledMaintenanceState>
  >([]);

  StatusPageUtil.checkIfUserHasLoggedIn();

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

      const eventId: string | undefined = Navigation.parseIdParam(
        Navigation.getLastParamAsString(),
      )?.toString();

      // No id: nothing is asked for, and the empty state says so.
      if (!eventId) {
        setIsLoading(false);
        props.onLoadComplete();
        return;
      }

      /*
       * Read with GET (#12391): a page for everyone answers with an ETag
       * that the browser, and any cache in front of OneUptime, keeps for a
       * few seconds; a page that is not is answered no-store, kept by none.
       */
      const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
        url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
          `/scheduled-maintenance-events/${id.toString()}/${eventId}`,
        ),
        headers: API.getDefaultHeaders(),
      });

      if (!response.isSuccess()) {
        throw response;
      }
      const data: JSONObject = response.data;

      const scheduledMaintenanceEventsPublicNotes: Array<ScheduledMaintenancePublicNote> =
        BaseModel.fromJSONArray(
          (data["scheduledMaintenanceEventsPublicNotes"] as JSONArray) || [],
          ScheduledMaintenancePublicNote,
        );

      const rawScheduledMaintenanceEvents: JSONArray =
        (data["scheduledMaintenanceEvents"] as JSONArray) || [];

      /*
       * An empty response means this event is not on this status page. Keep it null -
       * deserializing an empty object here yields a model with no data, which renders
       * as a blank event instead of the empty state below.
       */
      const scheduledMaintenanceEvent: ScheduledMaintenance | null =
        rawScheduledMaintenanceEvents.length > 0
          ? BaseModel.fromJSONObject(
              rawScheduledMaintenanceEvents[0] as JSONObject,
              ScheduledMaintenance,
            )
          : null;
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

      // save data. set()
      setScheduledMaintenanceStates(scheduledMaintenanceStates);
      setscheduledMaintenanceEventsPublicNotes(
        scheduledMaintenanceEventsPublicNotes,
      );
      setscheduledMaintenanceEvent(scheduledMaintenanceEvent);
      setStatusPageResources(statusPageResources);

      setscheduledMaintenanceStateTimelines(scheduledMaintenanceStateTimelines);

      setMonitorsInGroup(monitorsInGroup);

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
      setParsedData(null);
      return;
    }

    if (!scheduledMaintenanceEvent) {
      return;
    }
    setParsedData(
      getScheduledEventEventItem({
        scheduledMaintenance: scheduledMaintenanceEvent,
        scheduledMaintenanceEventsPublicNotes,
        scheduledMaintenanceStateTimelines,
        statusPageResources,
        monitorsInGroup,
        isPreviewPage: Boolean(StatusPageUtil.isPreviewPage()),
        isSummary: false,
        scheduledMaintenanceStates,
      }),
    );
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
        title={t("scheduledEvents.report")}
        isTitleTranslated={true}
        /*
         * The event in a calendar app, once it is read - while it is still
         * to come or under way; an event that is over is history.
         */
        headerRight={
          scheduledMaintenanceEvent?.startsAt &&
          (scheduledMaintenanceEvent.id || scheduledMaintenanceEvent._id) &&
          ScheduledMaintenanceStartUtil.getPhase({
            states: scheduledMaintenanceStates,
            state: scheduledMaintenanceEvent.currentScheduledMaintenanceState,
          }) !== ScheduledMaintenancePhaseOfState.Over ? (
            <AddEventToCalendarButton
              eventId={(scheduledMaintenanceEvent.id ||
                scheduledMaintenanceEvent._id)!.toString()}
              title={scheduledMaintenanceEvent.title || ""}
              startsAt={scheduledMaintenanceEvent.startsAt}
              endsAt={scheduledMaintenanceEvent.endsAt}
            />
          ) : undefined
        }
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
          {
            title: t("scheduledEvents.singular"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_SCHEDULED_EVENT_DETAIL] as Route)
                : (RouteMap[PageMap.SCHEDULED_EVENT_DETAIL] as Route),
              Navigation.getLastParamAsObjectID(),
            ),
          },
        ]}
      >
        {pageContent}
      </Page>
    );
  };

  if (isLoading) {
    return renderPage(<EventDetailSkeleton />);
  }

  if (error) {
    return renderPage(<ErrorMessage message={error} />);
  }

  /*
   * Only wait on parsedData when there is an event to parse, so that a missing event
   * falls through to the empty state below instead of loading forever.
   */
  if (scheduledMaintenanceEvent && !parsedData) {
    return renderPage(<EventDetailSkeleton />);
  }

  return renderPage(
    <>
      {scheduledMaintenanceEvent && parsedData ? (
        <EventItem {...parsedData} />
      ) : (
        <></>
      )}
      {!scheduledMaintenanceEvent ? (
        <EmptyState
          id="scheduled-event-empty-state"
          title={t("scheduledEvents.singular")}
          description={t("scheduledEvents.notFound")}
          icon={IconProp.Clock}
        />
      ) : (
        <></>
      )}
    </>,
  );
};

export default Overview;
