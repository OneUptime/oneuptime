import {
  ReaderDateTimeFormat,
  getDateLocale,
  getDateTimeFormat,
} from "Common/Types/DateLanguage";
import { getOwnedByQuery } from "./HomeOverviewData";
import { getHomeListRoute } from "./HomeListRoute";
import { HomeOwnerFacets } from "./HomeOwnerFilter";
import { formatRelativeTime, toDate } from "./HomeRelativeTime";
import { HOME_ROW_CARD_BODY_CLASS_NAME } from "./HomeRowCard";
import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import ScheduledMaintenanceStateUtil from "../../Utils/ScheduledMaintenanceState";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import OwnedBy from "Common/Types/BaseDatabase/OwnedBy";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useLiveRefresh from "Common/UI/Utils/UseLiveRefresh";
import useTranslator from "Common/UI/Utils/UseTranslator";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  getLineDirection,
  LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
} from "Common/UI/Utils/LineDirection";
import { ReadingDirection } from "Common/Types/ReadingDirection";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * The next few maintenance windows, soonest first: what is about to change
 * for the people using this project's services. An event is upcoming while
 * it waits for its Starts At - in the scheduled state, or in a state of the
 * project's own placed after Scheduled and before Ongoing - exactly the
 * events its status pages list as upcoming.
 *
 * While Home is filtered by owner (#12701), the windows are those the Owner
 * chip matches, the card says so, and View all opens every event with the
 * same chip set.
 */

export const UPCOMING_MAINTENANCE_DESCRIPTION: string = translationKey(
  "The next scheduled maintenance windows, soonest first.",
);

// The card's description while Home is filtered by owner (#12701).
export const OWNERS_UPCOMING_MAINTENANCE_DESCRIPTION: string = translationKey(
  "The next scheduled maintenance windows that match the owner filter, soonest first.",
);

export const UPCOMING_MAINTENANCE_LIMIT: number = 3;

// What the card shows: a change to an event can move it in or out.
export const UPCOMING_MAINTENANCE_LIVE_MODEL_TYPES: ReadonlyArray<{
  new (): BaseModel;
}> = [ScheduledMaintenance];

export const fetchUpcomingMaintenance: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<{ items: Array<ScheduledMaintenance>; count: number }> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<{ items: Array<ScheduledMaintenance>; count: number }> => {
  const waitingStates: Array<ScheduledMaintenanceState> =
    await ScheduledMaintenanceStateUtil.getWaitingToStartScheduledMaintenanceStates(
      projectId,
    );

  if (waitingStates.length === 0) {
    return { items: [], count: 0 };
  }

  const result: ListResult<ScheduledMaintenance> =
    await ModelAPI.getList<ScheduledMaintenance>({
      modelType: ScheduledMaintenance,
      query: {
        projectId: projectId,
        currentScheduledMaintenanceStateId: new Includes(
          waitingStates
            .map((state: ScheduledMaintenanceState) => {
              return state.id;
            })
            .filter((id: ObjectID | null | undefined): id is ObjectID => {
              return Boolean(id);
            }),
        ),
        ...getOwnedByQuery<ScheduledMaintenance>(ownedBy),
      },
      select: {
        _id: true,
        title: true,
        startsAt: true,
        endsAt: true,
      },
      sort: {
        startsAt: SortOrder.Ascending,
      },
      limit: UPCOMING_MAINTENANCE_LIMIT,
      skip: 0,
    });

  return {
    items: result.data,
    count: typeof result.count === "number" ? result.count : result.data.length,
  };
};

/*
 * A part of the day an event starts on - its month ("Oct", "Okt.") or its
 * day of the month - in the reader's language and the time zone the
 * dashboard shows times in.
 */
export const formatCalendarPart: (data: {
  date: Date;
  part: "month" | "day";
  language: string;
}) => string = (data: {
  date: Date;
  part: "month" | "day";
  language: string;
}): string => {
  const options: Intl.DateTimeFormatOptions =
    data.part === "month" ? { month: "short" } : { day: "numeric" };

  /*
   * The day from OneUptime's own zone data, as every date (#10038), on the
   * Gregorian calendar the dashboard counts in: a bare "fa" named the
   * month of the Solar Hijri one. A language Intl does not know is English.
   */
  const format: ReaderDateTimeFormat | null = getDateTimeFormat({
    locale: getDateLocale(data.language),
    timezones: [OneUptimeDate.getCurrentTimezone().toString()],
    options: options,
  });

  return format ? format.format(data.date) : "";
};

export interface ComponentProps {
  projectId: ObjectID;
  now: Date;
  refreshKey?: number | undefined;
  // Home's owner filter (#12701): the windows it reads, and the list it opens.
  ownedBy?: OwnedBy | null | undefined;
  ownerFacets?: HomeOwnerFacets | null | undefined;
}

type UpcomingState =
  | { status: "loading" }
  | { status: "failed" }
  | { status: "loaded"; items: Array<ScheduledMaintenance>; count: number };

const UpcomingMaintenance: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const projectIdString: string = props.projectId.toString();
  const ownedBy: OwnedBy | null = props.ownedBy || null;
  // The owner filter by its value: "" for the whole project.
  const ownerFilterKey: string = ownedBy ? ownedBy.toString() : "";
  // What the card reads: the project, narrowed to the owner filter.
  const readKey: string = `${projectIdString}|${ownerFilterKey}`;
  const [state, setState] = useState<UpcomingState>({ status: "loading" });

  // The project, and owner filter, the card last had an answer for.
  const answeredProjectId: MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  /*
   * Bumped when a maintenance event of the project changes (#8963): one
   * scheduled, moved, or starting at its time - which takes it from here to
   * Needs attention's maintenance in progress, read again beside it
   * (UseHomeOverview). Read again as Refresh reads it, keeping what is on
   * screen; at most once every few seconds, never while the tab is hidden.
   */
  const [liveRefreshKey, setLiveRefreshKey] = useState<number>(0);

  useLiveRefresh({
    modelTypes: UPCOMING_MAINTENANCE_LIVE_MODEL_TYPES,
    isEnabled: true,
    getTenantId: (): ObjectID => {
      return props.projectId;
    },
    refresh: async (): Promise<void> => {
      setLiveRefreshKey((key: number): number => {
        return key + 1;
      });
    },
  });

  useEffect(() => {
    let isCurrent: boolean = true;

    /*
     * Another project, or another owner filter, starts from nothing.
     * Refresh keeps what is on screen until the new answer lands, so the
     * card does not blink out and back while the same windows are read
     * again.
     */
    if (answeredProjectId.current !== readKey) {
      setState({ status: "loading" });
    }

    fetchUpcomingMaintenance(new ObjectID(projectIdString), ownedBy)
      .then((result: { items: Array<ScheduledMaintenance>; count: number }) => {
        if (isCurrent) {
          answeredProjectId.current = readKey;
          setState({ status: "loaded", ...result });
        }
      })
      .catch(() => {
        if (isCurrent) {
          answeredProjectId.current = readKey;
          setState({ status: "failed" });
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [projectIdString, ownerFilterKey, props.refreshKey, liveRefreshKey]);

  /*
   * Nothing coming up, or a role that may not read maintenance: the card is
   * left out rather than drawn empty, so Home only shows what has something
   * to say. Scheduling one is a quick action at the top of the page.
   *
   * Nor is anything drawn while the windows are read. The card used to draw
   * placeholders that, for most projects - nothing scheduled - vanished a
   * moment later and moved the page up under the reader (#4918's review).
   * Now the card appears once, with its windows, when there are some; the
   * side column's card above it runs down to the row's end meanwhile.
   */
  if (state.status !== "loaded" || state.items.length === 0) {
    return <></>;
  }

  const items: Array<ScheduledMaintenance> = state.items;

  const listRoute: Route = getHomeListRoute(
    PageMap.SCHEDULED_MAINTENANCE_EVENTS,
    undefined,
    ownedBy ? props.ownerFacets : null,
  );

  const renderBody: () => ReactElement = (): ReactElement => {
    return (
      <ul className="divide-y divide-gray-100 border-t border-gray-100">
        {items.map((event: ScheduledMaintenance): ReactElement => {
          const id: string = event._id?.toString() || "";
          const startsAt: Date | undefined = toDate(event.startsAt);
          const titleDirection: ReadingDirection | undefined = getLineDirection(
            event.title,
            translator.language,
          );

          return (
            <li key={id}>
              <AppLink
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW] as Route,
                  { modelId: id },
                )}
                className="group flex items-center gap-3 px-5 py-3 transition-colors duration-150 ease-out hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 md:px-6"
              >
                <span
                  data-testid="home-upcoming-row"
                  data-id={id}
                  className="flex min-w-0 flex-1 items-center gap-3"
                >
                  {/*
                   * The day it starts, as a calendar leaf: month and day in
                   * the reader's language and time zone.
                   */}
                  <span
                    aria-hidden="true"
                    className="flex h-10 w-10 flex-none flex-col items-center justify-center rounded-lg bg-indigo-50 text-indigo-700 ring-1 ring-inset ring-indigo-200"
                  >
                    {startsAt ? (
                      <>
                        <span className="text-[10px] font-semibold uppercase leading-3">
                          {formatCalendarPart({
                            date: startsAt,
                            part: "month",
                            language: translator.language,
                          })}
                        </span>
                        <span className="text-sm font-semibold leading-4">
                          {formatCalendarPart({
                            date: startsAt,
                            part: "day",
                            language: translator.language,
                          })}
                        </span>
                      </>
                    ) : (
                      <Icon icon={IconProp.Clock} className="h-4 w-4" />
                    )}
                  </span>
                  <span className="min-w-0 flex-1">
                    {/*
                     * Cut short at its own end: an English title on an
                     * Arabic page loses its end, not its start
                     * (LineDirection).
                     */}
                    <span
                      className={`block truncate text-sm font-medium text-gray-900${
                        titleDirection
                          ? ` ${LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME}`
                          : ""
                      }`}
                      dir={titleDirection}
                    >
                      {event.title || translator.translateText("Untitled")}
                    </span>
                    {startsAt ? (
                      <span
                        className="mt-0.5 block truncate text-xs text-gray-500"
                        title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                          startsAt,
                        )}
                      >
                        {translator.translateTemplate(
                          /*
                           * Still waiting after its time: the clock starts
                           * it on its next pass.
                           */
                          startsAt.getTime() < props.now.getTime()
                            ? "Due to start {{time}}"
                            : "Starts {{time}}",
                          {
                            time: formatRelativeTime({
                              date: startsAt,
                              now: props.now,
                              language: translator.language,
                            }),
                          },
                        )}
                      </span>
                    ) : (
                      <></>
                    )}
                  </span>
                </span>
                <Icon
                  icon={IconProp.ChevronRight}
                  className="h-4 w-4 flex-none text-gray-400 transition-transform duration-150 ease-out motion-reduce:transition-none group-hover:translate-x-0.5 [&:dir(rtl)]:group-hover:-translate-x-0.5"
                />
              </AppLink>
            </li>
          );
        })}
      </ul>
    );
  };

  return (
    <div
      data-testid="home-upcoming-maintenance"
      className="ou-animate-panel-in"
    >
      {/*
       * The last card of Home's side column: it runs down to the end of the
       * row, level with Needs attention, with any room under its rows.
       */}
      <Card
        fillHeight={true}
        title="Upcoming maintenance"
        description={
          ownedBy
            ? OWNERS_UPCOMING_MAINTENANCE_DESCRIPTION
            : UPCOMING_MAINTENANCE_DESCRIPTION
        }
        headerLayout="stacked"
        rightElement={
          <AppLink
            to={listRoute}
            className="text-xs font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
          >
            <span data-testid="home-upcoming-view-all">
              {translator.translateText("View all")}
            </span>
          </AppLink>
        }
        bodyClassName={HOME_ROW_CARD_BODY_CLASS_NAME}
      >
        {renderBody()}
      </Card>
    </div>
  );
};

export default UpcomingMaintenance;
