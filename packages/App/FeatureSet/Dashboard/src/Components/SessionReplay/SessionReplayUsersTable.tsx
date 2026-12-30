import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import API from "Common/UI/Utils/API/API";
import Route from "Common/Types/API/Route";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { SessionReplayUsersCursorDto } from "Common/Types/Rum/SessionReplayApi";
import { VoidFunction } from "Common/Types/FunctionTypes";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Table from "Common/UI/Components/Table/Table";
import Columns from "Common/UI/Components/Table/Types/Columns";
import FieldType from "Common/UI/Components/Types/FieldType";
import StatusBadge, {
  StatusBadgeType,
} from "Common/UI/Components/StatusBadge/StatusBadge";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Navigation from "Common/UI/Utils/Navigation";
import {
  composedValue,
  formatInline,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  describeSessionReplayListError,
  SessionReplayListErrorCopy,
  SessionReplayListFailure,
} from "./SessionReplayEmptyReason";
import {
  SessionReplayAdvancedFilters,
  SessionReplayUserSessionsHandoff,
} from "./SessionReplayListFilters";
import { formatSessionDuration } from "./SessionReplayPlayability";
import {
  fetchSessionReplayUsers,
  SessionReplayUserRollup,
  SessionReplayUsersResult,
} from "./SessionReplayUsersApi";
import {
  describeUserRollup,
  SessionUserDescription,
} from "./SessionReplayUserIdentity";
import SessionReplayUserAvatar from "./SessionReplayUserAvatar";
import { RUM_REPLAY_USERS_METRIC_DESCRIPTIONS } from "../MetricDescriptions/RumMetricDescriptions";
import { getUserFlowScopeOfRollup } from "../UserFlow/UserFlowScope";
import { buildUserFlowScopeRoute } from "../UserFlow/UserFlowScopeRoute";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import { formatReaderNumber } from "Common/Types/DateLanguage";

/*
 * The Users page's table: the same window of sessions the flat list shows, rolled
 * up by person by the /users route - one row per identified user, one per
 * anonymous visitor (a browser the recorder linked with a visitor id), and
 * at most one "Unlinked sessions" bucket for recordings an older recorder
 * left with neither.
 *
 * It is its own table, not a client-side grouping of the session page: a
 * keyset page of 20 sessions would show "3 sessions" for a person who had
 * 30, with the other 27 on pages the viewer has not fetched, and a count
 * that lies at the page boundary is worse than no count. The server does
 * the rollup over the whole window and pages the PEOPLE instead.
 *
 * Every row answers "who had trouble, and where do I click to see it":
 * the whole row (or its Sessions action) hands the person's identity
 * filter to the page, which opens the session list on it, and the row's ⋯
 * menu holds Watch latest, their newest recording without a second request,
 * and View journey, their sessions page by page on the User Flows page.
 */

/*
 * Rows a page until the reader picks another of the shared sizes (10, 20,
 * 25, 50 or 100, DefaultItemsOnPageOptions), all inside the route's own
 * ceiling (MAX_SESSION_REPLAY_USERS_LIMIT, 200). The picker offered this
 * one size alone, a control that did nothing (#6565).
 */
export const SESSION_REPLAY_USERS_PAGE_SIZE: number = 50;

export interface SessionReplayUsersTableProps {
  rumApplicationId: string;
  timeRange: RangeStartAndEndDateTime;
  /*
   * Bumped by the page's Refresh button. The table refetches whenever it
   * changes, so the card button reloads the rollup without remounting it.
   */
  reloadToken: number;
  /*
   * "Show me this person's sessions". The filter selects them; the key and
   * label ride along because the page hands this across a route boundary,
   * and the list needs the digest in the URL and the label out of it (see
   * buildUserSessionsListSearch).
   */
  onViewUserSessions: (handoff: SessionReplayUserSessionsHandoff) => void;
}

interface SessionReplayUsersTableRow extends SessionReplayUserRollup {
  cells: Array<ReactElement>;
  /*
   * The newest recording, when Watch latest belongs in the row's ⋯ menu -
   * that is, when Sessions holds the row's button. Null otherwise: either
   * there is no recording to open, or Watch latest is the row's button
   * itself (see getUserRollupCells).
   */
  watchLatestMenuRoute: Route | null;
  /* This person on the User Flows page; null for the unlinked bucket. */
  journeyRoute: Route | null;
}

interface UserRowContext {
  rumApplicationId: string;
  timeRange: RangeStartAndEndDateTime;
  nowUnixMs: number;
  onViewUserSessions: (handoff: SessionReplayUserSessionsHandoff) => void;
  // The reader's: every word a row draws is looked up with it.
  translator: Translator;
}

// A fixed line in the translator's language.
function translateLine(text: string, translator: Translator): string {
  return translator.translateText(text) || text;
}

function routeForSession(
  rumApplicationId: string,
  sessionId: string,
): Route | null {
  if (!sessionId) {
    return null;
  }

  try {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_VIEW] as Route,
      { modelId: new ObjectID(rumApplicationId), subModelId: sessionId },
    );
  } catch {
    return null;
  }
}

function describeRow(
  row: SessionReplayUserRollup,
  translator?: Translator,
): SessionUserDescription {
  return describeUserRollup(
    {
      kind: row.kind,
      identifiedUserKey: row.identifiedUserKey,
      visitorId: row.visitorId,
      identifiedUserLabel: row.identifiedUserLabel,
      isIdentityVisible: row.isIdentityVisible,
    },
    translator,
  );
}

/*
 * "List every session from Visitor 7f3a2b": the person in the sentence's
 * language, as their cell names them.
 */
function describeListEverySession(
  row: SessionReplayUserRollup,
  translator: Translator,
): string {
  return translator.translateTemplate("List every session from {{user}}", {
    user: composedValue((sentence: Translator): string => {
      return describeRow(row, sentence).text;
    }),
  });
}

/* The row's filter with the digest and label it was rolled up under. */
function handoffFor(
  row: SessionReplayUserRollup,
  filter: Partial<SessionReplayAdvancedFilters>,
): SessionReplayUserSessionsHandoff {
  return {
    filter: filter,
    identifiedUserKey: row.identifiedUserKey,
    identifiedUserLabel: row.identifiedUserLabel ?? "",
  };
}

/*
 * Where Watch latest sits on a row. With a person to filter by, Sessions is
 * the row's button and Watch latest waits in the ⋯ menu beside it. With
 * nobody to filter by - the unlinked bucket - it is the only thing the row
 * can do, so it is the row's button instead: a menu of one would only add a
 * click. This returns the menu's route, and null in that second case.
 */
export function getWatchLatestMenuRoute(
  row: SessionReplayUserRollup,
  rumApplicationId: string,
): Route | null {
  if (!describeRow(row).filter) {
    return null;
  }

  return routeForSession(rumApplicationId, row.lastSessionId);
}

/*
 * The row's ⋯ menu: Watch latest and View journey, whenever Sessions holds
 * the row's button. Sessions itself stays the Actions cell's own button rather
 * than an entry here, because its title names the person on that row and a row
 * action's tooltip is one string for the whole table. The split never sees it,
 * so both are pinned to the menu - left to the split, they would become
 * buttons beside Sessions.
 */
const SESSION_REPLAY_USER_ROW_ACTIONS: Array<
  ActionButtonSchema<SessionReplayUsersTableRow>
> = [
  {
    title: "Watch latest",
    icon: IconProp.Play,
    buttonStyleType: ButtonStyleType.OUTLINE,
    placement: ActionButtonPlacement.MoreMenu,
    tooltip: "Watch this person's newest session",
    isVisible: (row: SessionReplayUsersTableRow): boolean => {
      return Boolean(row.watchLatestMenuRoute);
    },
    onClick: (
      row: SessionReplayUsersTableRow,
      onCompleteAction: VoidFunction,
    ): void => {
      if (row.watchLatestMenuRoute) {
        Navigation.navigate(row.watchLatestMenuRoute);
      }

      onCompleteAction();
    },
  },
  {
    title: "View journey",
    icon: IconProp.Share,
    buttonStyleType: ButtonStyleType.OUTLINE,
    placement: ActionButtonPlacement.MoreMenu,
    tooltip: "See this person's sessions page by page, on User Flows",
    isVisible: (row: SessionReplayUsersTableRow): boolean => {
      return Boolean(row.journeyRoute);
    },
    onClick: (
      row: SessionReplayUsersTableRow,
      onCompleteAction: VoidFunction,
    ): void => {
      if (row.journeyRoute) {
        Navigation.navigate(row.journeyRoute);
      }

      onCompleteAction();
    },
  },
];

// A short column's second line: broken evenly where it must break.
export const SESSION_REPLAY_USERS_SUBLINE_CLASS_NAME: string = "text-balance";

function getUserRollupCells(
  row: SessionReplayUserRollup,
  context: UserRowContext,
): Array<ReactElement> {
  const translator: Translator = context.translator;
  const user: SessionUserDescription = describeRow(row, translator);
  const isUnlinkedBucket: boolean = row.kind === "anonymous";
  const watchRoute: Route | null = routeForSession(
    context.rumApplicationId,
    row.lastSessionId,
  );

  const deviceParts: Array<string> = [
    [row.browserName, row.browserVersion].filter(Boolean).join(" "),
    row.osName,
    row.countryCode,
  ].filter((part: string): boolean => {
    return Boolean(part);
  });

  const traitCount: number = row.identifiedUserTraits
    ? Object.keys(row.identifiedUserTraits).length
    : 0;

  /*
   * The device line describes the NEWEST session, which is what the
   * server projects; a person on two devices is one row, and the line
   * says which one they used last.
   */
  const subline: string = isUnlinkedBucket
    ? translateLine(
        "Recorded by a recorder that sent no visitor id",
        translator,
      )
    : formatInline(
        [
          deviceParts.length > 0
            ? formatInline(deviceParts, translator)
            : translateLine("Unknown device", translator),
          traitCount > 0
            ? translator.translatePlural(
                { one: "{{count}} trait", other: "{{count}} traits" },
                traitCount,
              )
            : "",
        ].filter(Boolean),
        translator,
      );

  const nameClassName: string = isUnlinkedBucket
    ? "font-medium text-gray-700"
    : user.kind === "identified"
      ? "font-medium text-gray-900"
      : user.kind === "hidden"
        ? "italic text-gray-500"
        : "text-gray-700";

  const lastSeen: Date | null =
    row.lastSeenUnixMs > 0 ? new Date(row.lastSeenUnixMs) : null;
  const firstSeen: Date | null =
    row.firstSeenUnixMs > 0 ? new Date(row.firstSeenUnixMs) : null;

  const signalBadges: Array<ReactElement> = [];

  if (row.errorCount > 0) {
    signalBadges.push(
      <span
        key="errors"
        className="inline-flex"
        title={translator.translatePlural(
          { one: "in {{count}} session", other: "in {{count}} sessions" },
          row.errorSessionCount,
        )}
      >
        <StatusBadge
          text={translator.translatePlural(
            { one: "{{count}} error", other: "{{count}} errors" },
            row.errorCount,
          )}
          type={StatusBadgeType.Danger}
        />
      </span>,
    );
  }

  if (row.frustrationCount > 0) {
    signalBadges.push(
      <span key="frustration" className="inline-flex">
        <StatusBadge
          text={translator.translatePlural(
            { one: "{{count}} frustration", other: "{{count}} frustration" },
            row.frustrationCount,
          )}
          type={StatusBadgeType.Warning}
        />
      </span>,
    );
  }

  /*
   * The person's cell is a one-column grid (a minmax(0, 1fr) track adds
   * nothing to the column's minimum width): a long name or device line ends
   * in "..." where the column does rather than widening the table past its
   * card.
   */
  return [
    <div key="0" className="grid grid-cols-1">
      <div className="flex min-w-0 items-center gap-3">
        <SessionReplayUserAvatar
          initials={user.initials}
          hue={user.hue}
          size="md"
        />
        <div className="min-w-0">
          <div
            className={`truncate text-sm ${nameClassName}`}
            data-testid="session-user-name"
            data-user-kind={user.kind}
            title={isUnlinkedBucket ? undefined : user.title}
          >
            {isUnlinkedBucket
              ? translateLine("Unlinked sessions", translator)
              : user.text}
          </div>
          <div className="mt-0.5 truncate text-xs text-gray-500">{subline}</div>
        </div>
      </div>
    </div>,
    <div key="1">
      <div
        className="text-sm font-semibold tabular-nums text-gray-900"
        data-testid="session-user-count"
      >
        {formatReaderNumber(row.sessionCount)}
      </div>
      {/*
       * The short columns' second lines break evenly where they must ("first
       * seen 12 / minutes ago"), never leaving one word on a line of its own
       * ("first seen 12 minutes / ago").
       */}
      <div
        className={`text-xs text-gray-500 ${SESSION_REPLAY_USERS_SUBLINE_CLASS_NAME}`}
        data-testid="session-user-first-seen"
      >
        {row.liveSessionCount > 0
          ? translator.translatePlural(
              { one: "{{count}} live", other: "{{count}} live" },
              row.liveSessionCount,
            )
          : firstSeen
            ? // The time follows the sentence's language.
              translator.translateTemplate("first seen {{time}}", {
                time: OneUptimeDate.fromNow(firstSeen),
              })
            : ""}
      </div>
    </div>,
    <div key="2">
      {lastSeen ? (
        <time
          dateTime={lastSeen.toISOString()}
          className="block text-sm text-gray-900"
          data-testid="session-user-last-seen"
        >
          {OneUptimeDate.fromNow(lastSeen)}
          <span
            className={`mt-0.5 block text-xs text-gray-500 ${SESSION_REPLAY_USERS_SUBLINE_CLASS_NAME}`}
          >
            {OneUptimeDate.getDateAsLocalFormattedString(lastSeen)}
          </span>
        </time>
      ) : (
        <TableEmptyValue />
      )}
    </div>,
    <div key="3">
      <div className="font-mono text-sm font-medium tabular-nums text-gray-900">
        {getValueOrQuietDash(
          formatSessionDuration(row.totalDurationMs, translator),
        )}
      </div>
      <div className="text-xs text-gray-500">
        {translator.translatePlural(
          { one: "{{count}} page", other: "{{count}} pages" },
          row.pageCount,
        )}
      </div>
    </div>,
    <div key="4">
      {signalBadges.length > 0 ? (
        <div className="flex flex-wrap gap-1.5">{signalBadges}</div>
      ) : (
        <span className="text-sm text-gray-500">
          {translateLine("Clean", translator)}
        </span>
      )}
    </div>,
    /*
     * The row's one button: Sessions when there is a person to filter by,
     * with Watch latest in the ⋯ menu the Table draws beside it (see
     * getWatchLatestMenuRoute); otherwise Watch latest itself, still a real
     * link so Cmd-click and middle-click open the player in a new tab.
     */
    <div key="5">
      {user.filter ? (
        <button
          type="button"
          className="inline-flex items-center gap-1.5 rounded-lg bg-white px-3 py-1.5 text-xs font-semibold text-gray-700 shadow-sm ring-1 ring-inset ring-gray-300 transition-colors hover:bg-indigo-600 hover:text-white hover:ring-indigo-600"
          title={describeListEverySession(row, translator)}
          data-testid="session-user-view-sessions"
          onClick={(): void => {
            context.onViewUserSessions(
              handoffFor(
                row,
                user.filter as Partial<SessionReplayAdvancedFilters>,
              ),
            );
          }}
        >
          <Icon icon={IconProp.List} className="h-3.5 w-3.5" />
          {translateLine("Sessions", translator)}
        </button>
      ) : watchRoute ? (
        <Link
          to={watchRoute}
          className="inline-flex items-center gap-1.5 rounded-lg bg-white px-3 py-1.5 text-xs font-semibold text-gray-700 shadow-sm ring-1 ring-inset ring-gray-300 transition-colors hover:bg-indigo-600 hover:text-white hover:ring-indigo-600"
          title={translator.translateTemplate(
            "Watch the newest session ({{id}})",
            { id: row.lastSessionId.slice(0, 8) },
          )}
          isTitleTranslated={true}
        >
          <Icon icon={IconProp.Play} className="h-3.5 w-3.5" />
          <span data-testid="session-user-watch-latest">
            {translateLine("Watch latest", translator)}
          </span>
        </Link>
      ) : (
        <></>
      )}
    </div>,
  ];
}

function getUserRollupRowProps(
  row: SessionReplayUserRollup,
  context: UserRowContext,
): React.HTMLAttributes<HTMLElement> {
  const user: SessionUserDescription = describeRow(row, context.translator);
  const filter: Partial<SessionReplayAdvancedFilters> | null = user.filter;

  const activate: (event: React.MouseEvent | React.KeyboardEvent) => void = (
    event: React.MouseEvent | React.KeyboardEvent,
  ): void => {
    if (!filter) {
      return;
    }

    const target: HTMLElement | null = event.target as HTMLElement | null;

    /*
     * The row's ⋯ menu is portalled to document.body, but React still
     * bubbles its clicks up the component tree to this row. A click that
     * landed outside the row's own elements - on the menu's padding, say -
     * is not a click on the row.
     */
    if (
      target instanceof Node &&
      event.currentTarget instanceof Node &&
      !event.currentTarget.contains(target)
    ) {
      return;
    }

    /* A click on a link or button inside the row is that control's, not the row's. */
    if (
      target &&
      target.closest &&
      target.closest("a, button, input, select")
    ) {
      return;
    }

    context.onViewUserSessions(handoffFor(row, filter));
  };

  const attributes: React.HTMLAttributes<HTMLElement> & {
    "data-testid": string;
    "data-group-key": string;
  } = {
    "data-testid": "session-user-row",
    "data-group-key": row.groupKey,
    className: filter
      ? "group cursor-pointer transition-colors hover:bg-gray-50 focus-within:bg-indigo-50/40 focus-visible:outline-indigo-600"
      : "",
    tabIndex: filter ? 0 : undefined,
    "aria-label": filter
      ? describeListEverySession(row, context.translator)
      : undefined,
    onClick: activate,
    onKeyDown: (event: React.KeyboardEvent<HTMLElement>): void => {
      if (event.key === "Enter" && event.target === event.currentTarget) {
        activate(event);
      }
    },
  };

  return attributes;
}

/*
 * The floor of the rollup's short columns, below the table's 10rem, so the
 * six columns fit a laptop's card at 1280px: Signals used to go under the
 * sticky Actions column there. Their words wrap.
 */
export const SESSION_REPLAY_USERS_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME: string =
  "min-w-[7rem]";

const SESSION_REPLAY_USER_COLUMNS: Columns<SessionReplayUsersTableRow> = [
  {
    title: "User",
    key: "groupKey",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-xs",
  },
  {
    title: "Sessions",
    key: "sessionCount",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-48",
    contentClassName: SESSION_REPLAY_USERS_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME,
    headerTooltip: RUM_REPLAY_USERS_METRIC_DESCRIPTIONS.sessions,
  },
  {
    title: "Last seen",
    key: "lastSeenUnixMs",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-48",
    contentClassName: SESSION_REPLAY_USERS_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME,
    headerTooltip: RUM_REPLAY_USERS_METRIC_DESCRIPTIONS.lastSeen,
  },
  {
    title: "Time",
    key: "totalDurationMs",
    headerTooltip: RUM_REPLAY_USERS_METRIC_DESCRIPTIONS.time,
  },
  {
    title: "Signals",
    key: "errorCount",
    wrapContent: true,
    wrapMaxWidthClassName: "max-w-56",
    contentClassName: SESSION_REPLAY_USERS_SHORT_COLUMN_MIN_WIDTH_CLASS_NAME,
    headerTooltip: RUM_REPLAY_USERS_METRIC_DESCRIPTIONS.signals,
  },
  { title: "Actions", key: "lastSessionId", type: FieldType.Actions },
].map(
  (
    column: {
      title: string;
      key: string | null;
      type?: FieldType;
      wrapContent?: boolean;
      wrapMaxWidthClassName?: string;
      contentClassName?: string;
      /* What the column's numbers mean, in an (i) beside the header. */
      headerTooltip?: string;
    },
    index: number,
  ) => {
    return {
      ...column,
      key: column.key as keyof SessionReplayUsersTableRow | null,
      type: column.type || FieldType.Element,
      disableSort: true,
      getElement: (row: SessionReplayUsersTableRow): ReactElement => {
        return row.cells[index] as ReactElement;
      },
    };
  },
);

const SessionReplayUsersTable: FunctionComponent<
  SessionReplayUsersTableProps
> = (props: SessionReplayUsersTableProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [rows, setRows] = useState<Array<SessionReplayUserRollup>>([]);
  const [hasMore, setHasMore] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  /*
   * What failed, as the server said it; worded when it is drawn, so the
   * words follow the reader's language.
   */
  const [error, setError] = useState<SessionReplayListFailure | null>(null);
  const [nowUnixMs, setNowUnixMs] = useState<number>((): number => {
    return Date.now();
  });

  /*
   * Everything that changes the result set. A page number only means
   * something under the query it was reached in, so the page is stored
   * WITH its query key and reads as 1 the moment the key moves - one
   * fetch on a range change, never a stale page 3 followed by page 1.
   */
  /* Rows a page: the list's own size until the reader picks another. */
  const [pageSize, setPageSize] = useState<number>(
    SESSION_REPLAY_USERS_PAGE_SIZE,
  );

  /*
   * The page size is part of the query: a cursor marks where a page of
   * that size ended, so a new size starts again on page 1, and the
   * cursors kept for the old size are dropped there (see load).
   */
  const queryKey: string = useMemo((): string => {
    return JSON.stringify({
      app: props.rumApplicationId,
      range: props.timeRange.range,
      start: props.timeRange.startAndEndDate?.startValue.toISOString() ?? null,
      end: props.timeRange.startAndEndDate?.endValue.toISOString() ?? null,
      size: pageSize,
    });
  }, [props.rumApplicationId, props.timeRange, pageSize]);

  const [page, setPage] = useState<{ number: number; queryKey: string }>({
    number: 1,
    queryKey: queryKey,
  });
  const pageNumber: number = page.queryKey === queryKey ? page.number : 1;

  /*
   * cursorForPage[n] fetches page n+1, learned when page n came back -
   * keyset pagination has no skip. Same shape as the session list's.
   */
  const cursorForPageRef: React.MutableRefObject<
    Map<number, SessionReplayUsersCursorDto>
  > = useRef<Map<number, SessionReplayUsersCursorDto>>(
    new Map<number, SessionReplayUsersCursorDto>(),
  );

  /* Generation guard: a slow stale response can never overwrite a newer one. */
  const loadGenerationRef: React.MutableRefObject<number> = useRef<number>(0);

  const load: (generation: number) => Promise<void> = useCallback(
    async (generation: number): Promise<void> => {
      try {
        setIsLoading(true);
        setError(null);

        const range: InBetween<Date> =
          RangeStartAndEndDateTimeUtil.getStartAndEndDate(props.timeRange);

        if (pageNumber === 1) {
          cursorForPageRef.current.clear();
        }

        const cursor: SessionReplayUsersCursorDto | undefined =
          cursorForPageRef.current.get(pageNumber - 1);

        const result: SessionReplayUsersResult = await fetchSessionReplayUsers({
          rumApplicationId: new ObjectID(props.rumApplicationId),
          startTime: range.startValue,
          endTime: range.endValue,
          limit: pageSize,
          ...(cursor ? { cursor: cursor } : {}),
        });

        if (generation !== loadGenerationRef.current) {
          return;
        }

        if (result.nextCursor) {
          cursorForPageRef.current.set(pageNumber, result.nextCursor);
        }

        setNowUnixMs(Date.now());
        setRows(result.users);
        setHasMore(result.nextCursor !== null);
      } catch (err) {
        if (generation === loadGenerationRef.current) {
          setError({
            message: API.getFriendlyMessage(err),
            statusCode:
              err instanceof HTTPErrorResponse ? err.statusCode : undefined,
          });
        }
      } finally {
        if (generation === loadGenerationRef.current) {
          setIsLoading(false);
        }
      }
    },
    [props.rumApplicationId, props.timeRange, pageNumber, pageSize],
  );

  const reload: VoidFunction = useCallback((): void => {
    loadGenerationRef.current += 1;
    void load(loadGenerationRef.current);
  }, [load]);

  useEffect((): (() => void) => {
    loadGenerationRef.current += 1;
    void load(loadGenerationRef.current);

    return (): void => {
      /* Invalidate in-flight responses when scope changes or we unmount. */
      loadGenerationRef.current += 1;
    };
  }, [load, props.reloadToken]);

  const context: UserRowContext = useMemo((): UserRowContext => {
    return {
      rumApplicationId: props.rumApplicationId,
      timeRange: props.timeRange,
      nowUnixMs: nowUnixMs,
      onViewUserSessions: props.onViewUserSessions,
      translator: translator,
    };
  }, [
    props.rumApplicationId,
    props.timeRange,
    nowUnixMs,
    props.onViewUserSessions,
    translator.language,
  ]);

  const tableRows: Array<SessionReplayUsersTableRow> =
    useMemo((): Array<SessionReplayUsersTableRow> => {
      return rows.map(
        (row: SessionReplayUserRollup): SessionReplayUsersTableRow => {
          return {
            ...row,
            cells: getUserRollupCells(row, context),
            watchLatestMenuRoute: getWatchLatestMenuRoute(
              row,
              context.rumApplicationId,
            ),
            journeyRoute: buildUserFlowScopeRoute({
              rumApplicationId: context.rumApplicationId,
              scope: getUserFlowScopeOfRollup(row),
              timeRange: context.timeRange,
            }),
          };
        },
      );
    }, [rows, context]);

  if (error) {
    const errorCopy: SessionReplayListErrorCopy =
      describeSessionReplayListError(
        error.message,
        error.statusCode,
        translator,
      );

    return (
      <div
        role="alert"
        data-testid="session-users-error"
        data-kind={errorCopy.kind}
        className="rounded-xl border border-red-200 bg-red-50 p-4"
      >
        <p className="text-sm font-semibold text-red-800">{errorCopy.title}</p>
        <p className="mt-1 text-sm text-red-700">{errorCopy.detail}</p>
        {/*
         * Retry starts level with the words above it: Button's own left
         * margin (md:ml-3, a dialog footer's) used to put it 12px right of
         * them.
         */}
        <div className="mt-3 flex flex-wrap gap-2">
          <Button
            title="Retry"
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.NORMAL}
            dataTestId="session-users-error-retry"
            onClick={reload}
          />
        </div>
      </div>
    );
  }

  return (
    <div data-testid="session-users-table">
      <Table<SessionReplayUsersTableRow>
        id="session-replay-users-table"
        data={tableRows}
        columns={SESSION_REPLAY_USER_COLUMNS}
        actionButtons={SESSION_REPLAY_USER_ROW_ACTIONS}
        getRowProps={(
          row: SessionReplayUsersTableRow,
        ): React.HTMLAttributes<HTMLElement> => {
          return getUserRollupRowProps(row, context);
        }}
        isLoading={isLoading}
        error=""
        singularLabel="User"
        pluralLabel="Users"
        currentPageNumber={pageNumber}
        totalItemsCount={pageSize * (pageNumber - 1) + rows.length}
        itemsOnPage={pageSize}
        hasMore={hasMore}
        // A page is found by the cursor that the one before it ends on.
        isSequential={true}
        paginationDataTestId="session-users-pagination"
        onNavigateToPage={(next: number, itemsOnPage: number): void => {
          if (itemsOnPage !== pageSize) {
            /* A new size is a new query: it starts on its first page. */
            setPageSize(itemsOnPage);

            return;
          }

          setPage({ number: next, queryKey: queryKey });
        }}
        sortBy={null}
        sortOrder={SortOrder.Descending}
        onSortChanged={(): void => {
          /* The route orders by last seen; there is nothing else to sort by. */
        }}
        noItemsMessage={
          <div
            className="flex bg-white px-6 py-12"
            data-testid="session-users-empty"
          >
            <div className="m-auto max-w-md text-center">
              <Icon
                icon={IconProp.UserGroup}
                className="mx-auto h-10 w-10 rounded-lg bg-indigo-50 p-2 text-indigo-500"
              />
              <h3 className="mt-3 text-sm font-semibold text-gray-900">
                {pageNumber > 1
                  ? translator.translateText("No more users")
                  : translator.translateText(
                      "No sessions in this range, so nobody to show yet.",
                    )}
              </h3>
              <p className="mt-1 text-sm text-gray-500">
                {pageNumber > 1
                  ? translator.translateTemplate(
                      "Page {{page}} is past the end of this list.",
                      { page: translator.formatNumber(pageNumber) },
                    )
                  : translator.translateText(
                      "Widen the time range above to see who was recorded earlier, or check the recording health strip if you expected sessions here.",
                    )}
              </p>
              {pageNumber > 1 && (
                <div className="mt-5">
                  <Button
                    title="Back to the previous page"
                    buttonStyle={ButtonStyleType.NORMAL}
                    onClick={(): void => {
                      setPage({
                        number: Math.max(1, pageNumber - 1),
                        queryKey: queryKey,
                      });
                    }}
                  />
                </div>
              )}
            </div>
          </div>
        }
      />
    </div>
  );
};

export default SessionReplayUsersTable;
