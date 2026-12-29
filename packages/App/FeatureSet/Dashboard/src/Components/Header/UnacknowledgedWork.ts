import {
  ActiveRecordsView,
  getActiveRecordsRoute,
} from "../ActiveRecords/ActiveRecords";
import {
  BELL_KINDS,
  BellKind,
} from "Common/Types/Dashboard/DashboardHeaderCounts";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import { HeaderAlertType } from "Common/UI/Components/HeaderAlert/HeaderAlert";
import {
  NotificationBellSection,
  NotificationItem,
} from "Common/UI/Components/HeaderAlert/NotificationBell/NotificationItem";
import Navigation from "Common/UI/Utils/Navigation";
import { PluralTemplate, Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT NOBODY HAS ACKNOWLEDGED YET, IN THE BELL (#16253, #16262).
 *
 * The bell counts the incidents, alerts and episodes still in the state new
 * ones start in, in every project the person belongs to, and says so: an
 * incident somebody is on is no news. It tells apart what waits for the
 * person who reads it - theirs or one of their teams', or paging an on-call
 * policy they are on duty for - from what waits for others alone. What
 * nobody was given waits for everyone: an open incident that no one is shown
 * as theirs is the one that goes unseen.
 *
 * Each line opens its list on the view that holds exactly what it counted
 * (ActiveRecords.ts).
 */
export interface UnacknowledgedCount {
  waitsForReader: number;
  // Of those, how many nobody was given: no owner, no role, no policy.
  hasNoOwner: number;
  waitsForOthers: number;
  /*
   * Whether the server could tell whose it is. All of it is the reader's
   * when it could not: more to look at, never something unseen.
   */
  isSplit: boolean;
}

export type UnacknowledgedWork = Record<BellKind, UnacknowledgedCount>;

export const NOTHING_UNACKNOWLEDGED: UnacknowledgedWork = Object.fromEntries(
  BELL_KINDS.map((kind: BellKind): [BellKind, UnacknowledgedCount] => {
    return [
      kind,
      { waitsForReader: 0, hasNoOwner: 0, waitsForOthers: 0, isSplit: false },
    ];
  }),
) as UnacknowledgedWork;

export const readNonNegativeCount: (value: unknown) => number = (
  value: unknown,
): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

// Every kind the header's counts hold (DashboardHeaderCountsResponse).
export const readUnacknowledgedWork: (
  answer: JSONObject,
) => Partial<UnacknowledgedWork> = (
  answer: JSONObject,
): Partial<UnacknowledgedWork> => {
  const work: Partial<UnacknowledgedWork> = {};

  for (const kind of BELL_KINDS) {
    if (typeof answer[`${kind}Count`] !== "number") {
      continue;
    }

    const total: number = readNonNegativeCount(answer[`${kind}Count`]);
    const waitsForOthers: number = Math.min(
      total,
      readNonNegativeCount(answer[`${kind}ForOthersCount`]),
    );

    work[kind] = {
      waitsForReader: total - waitsForOthers,
      hasNoOwner: Math.min(
        total - waitsForOthers,
        readNonNegativeCount(answer[`${kind}WithoutOwnerCount`]),
      ),
      waitsForOthers: waitsForOthers,
      isSplit: typeof answer[`${kind}ForOthersCount`] === "number",
    };
  }

  return work;
};

interface KindCopy {
  icon: IconProp;
  title: PluralTemplate;
}

const KINDS: Record<BellKind, KindCopy> = {
  [BellKind.Incidents]: {
    icon: IconProp.Alert,
    title: {
      one: "{{count}} Unacknowledged Incident",
      other: "{{count}} Unacknowledged Incidents",
    },
  },
  [BellKind.Alerts]: {
    icon: IconProp.ExclaimationCircle,
    title: {
      one: "{{count}} Unacknowledged Alert",
      other: "{{count}} Unacknowledged Alerts",
    },
  },
  [BellKind.AlertEpisodes]: {
    icon: IconProp.SquareStack3D,
    title: {
      one: "{{count}} Unacknowledged Alert Episode",
      other: "{{count}} Unacknowledged Alert Episodes",
    },
  },
  [BellKind.IncidentEpisodes]: {
    icon: IconProp.SquareStack3D,
    title: {
      one: "{{count}} Unacknowledged Incident Episode",
      other: "{{count}} Unacknowledged Incident Episodes",
    },
  },
};

const HAS_NO_OWNER: PluralTemplate = {
  one: "{{count}} has no owner",
  other: "{{count}} have no owner",
};

// The id of the line that counts what waits for others.
export const getForOthersItemId: (kind: BellKind) => string = (
  kind: BellKind,
): string => {
  return `${kind}ForOthers`;
};

// The bell's lines: the reader's first, then the others', each kind in turn.
export const getUnacknowledgedItems: (
  work: UnacknowledgedWork,
  translator: Translator,
) => Array<NotificationItem> = (
  work: UnacknowledgedWork,
  translator: Translator,
): Array<NotificationItem> => {
  const line: (data: {
    kind: BellKind;
    count: number;
    isForOthers: boolean;
    view: ActiveRecordsView;
    description?: string | undefined;
  }) => NotificationItem = (data: {
    kind: BellKind;
    count: number;
    isForOthers: boolean;
    view: ActiveRecordsView;
    description?: string | undefined;
  }): NotificationItem => {
    return {
      id: data.isForOthers ? getForOthersItemId(data.kind) : data.kind,
      icon: KINDS[data.kind].icon,
      title: translator.translatePlural(KINDS[data.kind].title, data.count),
      count: data.count,
      description: data.description,
      alertType: data.isForOthers
        ? HeaderAlertType.WARNING
        : HeaderAlertType.ERROR,
      section: data.isForOthers
        ? NotificationBellSection.WaitingForOthers
        : NotificationBellSection.WaitingForYou,
      onClick: () => {
        Navigation.navigate(getActiveRecordsRoute(data.kind, data.view));
      },
    };
  };

  const forReader: Array<NotificationItem> = BELL_KINDS.map(
    (kind: BellKind): NotificationItem => {
      const { waitsForReader, hasNoOwner, isSplit }: UnacknowledgedCount =
        work[kind];

      return line({
        kind: kind,
        count: waitsForReader,
        isForOthers: false,
        view: isSplit
          ? ActiveRecordsView.WaitingForYou
          : ActiveRecordsView.NotAcknowledged,
        /*
         * Said where only some of them have none: in a project that gives
         * nothing an owner, it would say the same on every line.
         */
        description:
          hasNoOwner > 0 && hasNoOwner < waitsForReader
            ? translator.translatePlural(HAS_NO_OWNER, hasNoOwner)
            : undefined,
      });
    },
  );

  const forOthers: Array<NotificationItem> = BELL_KINDS.map(
    (kind: BellKind): NotificationItem => {
      return line({
        kind: kind,
        count: work[kind].waitsForOthers,
        isForOthers: true,
        view: ActiveRecordsView.WaitingForOthers,
      });
    },
  );

  return [...forReader, ...forOthers];
};
