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
import { getAnnouncementEventItem } from "./Detail";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ComponentProps as EventHistoryDayListComponentProps } from "Common/UI/Components/EventHistoryList/EventHistoryDayList";
import EventHistoryList, {
  ComponentProps as EventHistoryListComponentProps,
} from "Common/UI/Components/EventHistoryList/EventHistoryList";
import { EventListSkeleton } from "../../Components/Skeleton/PageSkeletons";
import StatusPageAnnouncement from "Common/Models/DatabaseModels/StatusPageAnnouncement";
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
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  // How many days of history the server sent: what the page names.
  const [historyInDays, setHistoryInDays] = useState<number>(
    DEFAULT_STATUS_PAGE_HISTORY_IN_DAYS,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [announcements, setAnnouncements] = useState<
    Array<StatusPageAnnouncement>
  >([]);
  const [statusPageResources, setStatusPageResources] = useState<
    Array<StatusPageResource>
  >([]);
  const [monitorsInGroup, setMonitorsInGroup] = useState<
    Dictionary<Array<ObjectID>>
  >({});
  const [statusPageId, setStatusPageId] = useState<ObjectID | null>(null);

  const [activeAnnounementsParsedData, setActiveAnnouncementsParsedData] =
    useState<EventHistoryListComponentProps | null>(null);
  const [pastAnnouncementsParsedData, setPastAnnouncementsParsedData] =
    useState<EventHistoryListComponentProps | null>(null);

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
      setStatusPageId(id);
      /*
       * Read with GET (#12391): a page for everyone answers with an ETag
       * that the browser, and any cache in front of OneUptime, keeps for a
       * few seconds; a page that is not is answered no-store, kept by none.
       */
      const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
        url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
          `/announcements/${id.toString()}`,
        ),
        headers: API.getDefaultHeaders(),
      });

      if (!response.isSuccess()) {
        throw response;
      }
      const data: JSONObject = response.data;

      setHistoryInDays(readHistoryInDays(data));

      const announcements: Array<StatusPageAnnouncement> =
        BaseModel.fromJSONArray(
          (data["announcements"] as JSONArray) || [],
          StatusPageAnnouncement,
        );

      const statusPageResources: Array<StatusPageResource> =
        BaseModel.fromJSONArray(
          (data["statusPageResources"] as JSONArray) || [],
          StatusPageResource,
        );

      const monitorsInGroup: Dictionary<Array<ObjectID>> = data[
        "monitorsInGroup"
      ] as Dictionary<Array<ObjectID>>;

      // save data. set()
      setAnnouncements(announcements);
      setStatusPageResources(statusPageResources);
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

  type GetAnnouncementsParsedDataFunction = (
    announcements: Array<StatusPageAnnouncement>,
  ) => EventHistoryListComponentProps;

  const getAnouncementsParsedData: GetAnnouncementsParsedDataFunction = (
    announcements: Array<StatusPageAnnouncement>,
  ): EventHistoryListComponentProps => {
    const eventHistoryListComponentProps: EventHistoryListComponentProps = {
      items: [],
    };

    const days: Dictionary<EventHistoryDayListComponentProps> = {};

    for (const announcement of announcements) {
      const dayString: string = OneUptimeDate.getDateString(
        announcement.showAnnouncementAt!,
      );

      if (!days[dayString]) {
        days[dayString] = {
          date: announcement.showAnnouncementAt!,
          items: [],
        };
      }

      days[dayString]?.items.push(
        getAnnouncementEventItem({
          announcement,
          statusPageResources,
          monitorsInGroup,
          isPreviewPage: Boolean(StatusPageUtil.isPreviewPage()),
          isSummary: true,
          statusPageId,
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

  useEffect(() => {
    if (isLoading) {
      // parse data;
      setActiveAnnouncementsParsedData(null);
      setPastAnnouncementsParsedData(null);
      return;
    }

    const activeAnnouncement: Array<StatusPageAnnouncement> =
      announcements.filter((announcement: StatusPageAnnouncement) => {
        return (
          !announcement.endAnnouncementAt ||
          (announcement.endAnnouncementAt &&
            OneUptimeDate.isBefore(
              OneUptimeDate.getCurrentDate(),
              announcement.endAnnouncementAt!,
            ))
        );
      });

    const pastAnnouncement: Array<StatusPageAnnouncement> =
      announcements.filter((announcement: StatusPageAnnouncement) => {
        return (
          announcement.endAnnouncementAt &&
          OneUptimeDate.isAfter(
            OneUptimeDate.getCurrentDate(),
            announcement.endAnnouncementAt!,
          )
        );
      });

    setActiveAnnouncementsParsedData(
      getAnouncementsParsedData(activeAnnouncement),
    );
    setPastAnnouncementsParsedData(getAnouncementsParsedData(pastAnnouncement));
  }, [isLoading, statusPageId]);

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
        title={t("announcements.title")}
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
            title: t("announcements.title"),
            isTitleTranslated: true,
            to: RouteUtil.populateRouteParams(
              StatusPageUtil.isPreviewPage()
                ? (RouteMap[PageMap.PREVIEW_ANNOUNCEMENT_LIST] as Route)
                : (RouteMap[PageMap.ANNOUNCEMENT_LIST] as Route),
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
      {activeAnnounementsParsedData?.items &&
      activeAnnounementsParsedData?.items.length > 0 ? (
        <div>
          <Section title={t("announcements.active")} />

          <EventHistoryList items={activeAnnounementsParsedData?.items || []} />
        </div>
      ) : (
        <></>
      )}

      {pastAnnouncementsParsedData?.items &&
      pastAnnouncementsParsedData?.items.length > 0 ? (
        <div>
          <Section
            title={translator.translatePlural(
              HISTORY_WINDOW_WORDS.endedAnnouncements,
              historyInDays,
            )}
          />
          <EventHistoryList items={pastAnnouncementsParsedData?.items || []} />
        </div>
      ) : (
        <></>
      )}

      {announcements.length === 0 ? (
        <EmptyState
          id="announcements-empty-state"
          title={translator.translatePlural(
            HISTORY_WINDOW_WORDS.noAnnouncements,
            historyInDays,
          )}
          description={t("announcements.noneDescription")}
          icon={IconProp.Announcement}
        />
      ) : (
        <></>
      )}
    </>,
  );
};

export default Overview;
