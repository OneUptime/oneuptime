import AlertEpisodeFeed, {
  AlertEpisodeFeedEventType,
} from "../../../Models/DatabaseModels/AlertEpisodeFeed";
import AlertFeed, {
  AlertFeedEventType,
} from "../../../Models/DatabaseModels/AlertFeed";
import IncidentEpisodeFeed, {
  IncidentEpisodeFeedEventType,
} from "../../../Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentFeed, {
  IncidentFeedEventType,
} from "../../../Models/DatabaseModels/IncidentFeed";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import { Blue500, Yellow500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { isOnCallPageAgainRun } from "../../../Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import { isOnCallDirectPage } from "../../../Types/OnCallDutyPolicy/OnCallDirectPage";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { isOnCallObserverPage } from "../../../Types/OnCallDutyPolicy/OnCallObserverPage";
import { isOnCallTestPage } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import { MarkdownText } from "../../../Utils/Markdown/FeedMarkdown";
import AlertEpisodeFeedService from "../../Services/AlertEpisodeFeedService";
import AlertFeedService from "../../Services/AlertFeedService";
import IncidentEpisodeFeedService from "../../Services/IncidentEpisodeFeedService";
import IncidentFeedService from "../../Services/IncidentFeedService";
import QueryHelper from "../../Types/Database/QueryHelper";
import OnCallFeedText from "./OnCallFeedText";
import { OnCallRunStartedFeedKind } from "./OnCallRunStartedFeedPending";

/*
 * AN ON-CALL POLICY RUN'S "STARTED" OR "WAITING" ENTRY IN ITS RECORD'S FEED
 * (#13627).
 *
 * Every on-call policy run for an incident, an alert, an alert episode or an
 * incident episode writes one line to that record's feed when it is created
 * ("started paging", or "is not paging yet" for a held run), and a held run
 * writes "started paging" once its hold ends (startWaitingRun).
 *
 * Two things used to lose that entry:
 *   - A failed feed write (create*FeedItem was called without
 *     throwIfNotWritten, so the error was logged and dropped).
 *   - A server that stopped right after the run's row was inserted (or after
 *     claiming a waiting run) and before the feed entry was written.
 *
 * This helper builds the entry in one place and checks whether the record's
 * feed already holds it (hasFeedItem), so retries and recovery after a
 * server stop write the entry once and never duplicate it:
 *   - Matched by the policy's link path (`/on-call-duty/policies/<id>`, so
 *     renaming a policy between the first write and a check never fools it;
 *     or exact policyLink for custom URLs) and the exact wording surrounding
 *     the link (so a policy named "started paging" or a waiting entry is
 *     never mistaken for a started entry).
 *   - Scoped to `postedAt >= since` (run.createdAt for create / waiting,
 *     run.pagingStartsAt for a held run starting), so a second run of the
 *     same policy on the same record - or a run held for on-call hours
 *     restarting - is not fooled by an earlier run's entry.
 */

export interface OnCallRunStartedFeedItem {
  feedInfoInMarkdown: string;
  displayColor: Color;
  userId?: ObjectID | undefined;
}

interface FeedRow {
  feedInfoInMarkdown?: string | undefined;
  postedAt?: Date | string | undefined;
}

const STARTED_BY_MARKER: string = "started on-call policy ";

const WAITING_AFTER_STARTED_BY: ReadonlyArray<string> = [
  ". It is not paging yet.",
  " as observers. It is not paging yet.",
];

const WAITING_AFTER_POLICY: ReadonlyArray<string> = [
  " is not paging yet.",
  " is not paging as observers yet.",
];

const STARTED_AFTER_STARTED_BY: ReadonlyArray<string> = [".", " as observers."];

const STARTED_AFTER_POLICY: ReadonlyArray<string> = [
  " started paging.",
  " started paging as observers.",
  " started paging early.",
  " started paging as observers early.",
];

export default class OnCallRunStartedFeedEntry {
  /*
   * Whether a run has a "started" or "waiting" entry in a record's feed:
   * policy runs (not direct pages, not test pages, not page-again runs)
   * triggered by an incident, alert, alert episode or incident episode.
   */
  public static isApplicable(run: OnCallDutyPolicyExecutionLog): boolean {
    if (
      !run.projectId ||
      isOnCallDirectPage(run) ||
      isOnCallTestPage(run) ||
      isOnCallPageAgainRun(run)
    ) {
      return false;
    }

    return Boolean(
      run.triggeredByIncidentId ||
        run.triggeredByAlertId ||
        run.triggeredByAlertEpisodeId ||
        run.triggeredByIncidentEpisodeId,
    );
  }

  /*
   * The moment this start (or wait) began, used both as the earliest
   * postedAt to match in the record's feed and as the entry's postedAt:
   *   - explicit `startedAt` (e.g. startWaitingRun's claim time);
   *   - for a waiting entry: run.createdAt;
   *   - for a started entry on a run that waited: run.pagingStartsAt (which
   *     claimWaitingRun moved to the moment paging started);
   *   - otherwise: run.createdAt.
   */
  public static getSince(data: {
    run: OnCallDutyPolicyExecutionLog;
    kind: OnCallRunStartedFeedKind;
    startedAt?: Date | undefined;
  }): Date | undefined {
    const explicit: Date | undefined = this.parseDate(data.startedAt);

    if (explicit) {
      return explicit;
    }

    if (data.kind === OnCallRunStartedFeedKind.Waiting) {
      return this.parseDate(data.run.createdAt);
    }

    if (data.run.status !== OnCallDutyPolicyStatus.Waiting) {
      const pagingStartsAt: Date | undefined = this.parseDate(
        data.run.pagingStartsAt,
      );

      if (pagingStartsAt) {
        return pagingStartsAt;
      }
    }

    return this.parseDate(data.run.createdAt);
  }

  // Builds the feed entry's markdown, color and actor in one place.
  public static buildFeedItem(data: {
    run: OnCallDutyPolicyExecutionLog;
    kind: OnCallRunStartedFeedKind;
    policyLink: MarkdownText;
    startedEarlyReason?: string | undefined;
    startedFromWaiting?: boolean | undefined;
  }): OnCallRunStartedFeedItem {
    const run: OnCallDutyPolicyExecutionLog = data.run;
    const isObserverPage: boolean = isOnCallObserverPage(run);

    if (data.kind === OnCallRunStartedFeedKind.Waiting) {
      const startedByUserId: ObjectID | undefined =
        run.createdByUserId || run.triggeredByUserId;

      return {
        feedInfoInMarkdown: OnCallFeedText.getRunWaitingMarkdown({
          policyLink: data.policyLink,
          isStartedBySomeone: Boolean(startedByUserId),
          startedByWorkflowName: run.triggeredByWorkflowName,
          waitingMessage: run.statusMessage,
          isObserverPage: isObserverPage,
        }),
        displayColor: Blue500,
        userId: startedByUserId,
      };
    }

    /*
     * A run that waited starts paging via OneUptime (startWaitingRun), not
     * credited to a person or workflow; one that started straight away on
     * create keeps who started it.
     */
    const startedFromWaiting: boolean =
      data.startedFromWaiting !== undefined
        ? data.startedFromWaiting
        : Boolean(
            run.pagingStartsAt ||
              data.startedEarlyReason ||
              run.pagingStartedEarlyReason,
          );

    if (startedFromWaiting) {
      const startedEarlyReason: string | undefined =
        data.startedEarlyReason?.trim() ||
        run.pagingStartedEarlyReason?.trim() ||
        undefined;

      return {
        feedInfoInMarkdown: OnCallFeedText.getRunStartedMarkdown({
          policyLink: data.policyLink,
          isStartedBySomeone: false,
          startedEarlyReason: startedEarlyReason,
          isObserverPage: isObserverPage,
        }),
        displayColor: Yellow500,
        userId: undefined,
      };
    }

    const startedByUserId: ObjectID | undefined =
      run.createdByUserId || run.triggeredByUserId;

    return {
      feedInfoInMarkdown: OnCallFeedText.getRunStartedMarkdown({
        policyLink: data.policyLink,
        isStartedBySomeone: Boolean(startedByUserId),
        startedByWorkflowName: run.triggeredByWorkflowName,
        isObserverPage: isObserverPage,
      }),
      displayColor: Yellow500,
      userId: startedByUserId,
    };
  }

  /*
   * Whether the record's feed already has a matching "started" or "waiting"
   * entry for this run's policy since `since`. Throws on a failed read so
   * the caller can try again instead of writing a blind duplicate.
   */
  public static async hasFeedItem(data: {
    run: OnCallDutyPolicyExecutionLog;
    kind: OnCallRunStartedFeedKind;
    policyLink?: string | undefined;
    since?: Date | undefined;
  }): Promise<boolean> {
    const run: OnCallDutyPolicyExecutionLog = data.run;

    if (!this.isApplicable(run) || !run.onCallDutyPolicyId || !run.projectId) {
      return false;
    }

    const since: Date | undefined = this.parseDate(data.since);
    const rows: Array<FeedRow> = await this.readRecordOnCallFeedRows({
      run: run,
      since: since,
    });

    return rows.some((row: FeedRow): boolean => {
      if (since && row.postedAt) {
        const postedAt: Date | undefined = this.parseDate(row.postedAt);

        if (postedAt && postedAt.getTime() < since.getTime()) {
          return false;
        }
      }

      return this.matchesMarkdown({
        markdown: row.feedInfoInMarkdown || "",
        policyId: run.onCallDutyPolicyId!,
        policyLink: data.policyLink,
        kind: data.kind,
      });
    });
  }

  /*
   * Whether a feed entry's markdown is a "started" or "waiting" entry for
   * `policyId`. Pure, so policy names containing phrases like "started
   * paging" or "is not paging" never cause false positives, and renaming a
   * policy between write and check still matches by policy id in its link.
   */
  public static matchesMarkdown(data: {
    markdown: string;
    policyId: ObjectID | string;
    policyLink?: string | undefined;
    kind: OnCallRunStartedFeedKind;
  }): boolean {
    const markdown: string = (data.markdown || "").trim();

    if (!markdown) {
      return false;
    }

    const span: { start: number; end: number } | null = this.findPolicyBoldSpan(
      {
        markdown: markdown,
        policyId: data.policyId.toString(),
        policyLink: data.policyLink,
      },
    );

    if (!span) {
      return false;
    }

    const before: string = markdown.slice(0, span.start);
    const after: string = markdown.slice(span.end);
    const isStartedBy: boolean = before.endsWith(STARTED_BY_MARKER);

    if (data.kind === OnCallRunStartedFeedKind.Waiting) {
      if (
        isStartedBy &&
        WAITING_AFTER_STARTED_BY.some((prefix: string): boolean => {
          return after.startsWith(prefix);
        })
      ) {
        return true;
      }

      return WAITING_AFTER_POLICY.some((prefix: string): boolean => {
        return after.startsWith(prefix);
      });
    }

    if (isStartedBy && STARTED_AFTER_STARTED_BY.includes(after)) {
      return true;
    }

    return STARTED_AFTER_POLICY.some((prefix: string): boolean => {
      return after.startsWith(prefix);
    });
  }

  private static findPolicyBoldSpan(data: {
    markdown: string;
    policyId: string;
    policyLink?: string | undefined;
  }): { start: number; end: number } | null {
    const markdown: string = data.markdown;

    // 1. Exact bold policyLink match (also supports custom/stubbed URLs).
    if (data.policyLink) {
      let exactSearchFrom: number = 0;

      while (exactSearchFrom < markdown.length) {
        const exactIndex: number = markdown.indexOf(
          data.policyLink,
          exactSearchFrom,
        );

        if (exactIndex === -1) {
          break;
        }

        const linkEnd: number = exactIndex + data.policyLink.length;

        if (
          exactIndex >= 2 &&
          markdown.slice(exactIndex - 2, exactIndex) === "**" &&
          markdown.slice(linkEnd, linkEnd + 2) === "**"
        ) {
          return {
            start: exactIndex - 2,
            end: linkEnd + 2,
          };
        }

        exactSearchFrom = linkEnd;
      }
    }

    // 2. Match by policy URL path `/on-call-duty/policies/<policyId>` (survives policy renames).
    const policyPath: string = `/on-call-duty/policies/${data.policyId.toLowerCase()}`;
    const lowerMarkdown: string = markdown.toLowerCase();
    let searchFrom: number = 0;

    while (searchFrom < lowerMarkdown.length) {
      const pathIndex: number = lowerMarkdown.indexOf(policyPath, searchFrom);

      if (pathIndex === -1) {
        return null;
      }

      const afterPathIndex: number = pathIndex + policyPath.length;
      const nextChar: string = lowerMarkdown.charAt(afterPathIndex);

      if (
        nextChar !== ")" &&
        nextChar !== "/" &&
        nextChar !== "?" &&
        nextChar !== "#"
      ) {
        searchFrom = afterPathIndex;
        continue;
      }

      const closeIndex: number = markdown.indexOf(")**", afterPathIndex);

      if (closeIndex === -1) {
        searchFrom = afterPathIndex;
        continue;
      }

      const betweenPathAndClose: string = markdown.slice(
        afterPathIndex,
        closeIndex,
      );

      if (
        betweenPathAndClose.includes(")") ||
        betweenPathAndClose.includes(" ") ||
        betweenPathAndClose.includes("\n")
      ) {
        searchFrom = afterPathIndex;
        continue;
      }

      const urlOpenIndex: number = markdown.lastIndexOf("](", pathIndex);

      if (urlOpenIndex === -1) {
        searchFrom = afterPathIndex;
        continue;
      }

      const urlPrefix: string = markdown.slice(urlOpenIndex + 2, pathIndex);

      if (
        urlPrefix.includes(")") ||
        urlPrefix.includes(" ") ||
        urlPrefix.includes("\n")
      ) {
        searchFrom = afterPathIndex;
        continue;
      }

      const boldOpenIndex: number = markdown.lastIndexOf("**[", urlOpenIndex);

      if (boldOpenIndex === -1) {
        searchFrom = afterPathIndex;
        continue;
      }

      return {
        start: boldOpenIndex,
        end: closeIndex + 3,
      };
    }

    return null;
  }

  private static async readRecordOnCallFeedRows(data: {
    run: OnCallDutyPolicyExecutionLog;
    since?: Date | undefined;
  }): Promise<Array<FeedRow>> {
    const run: OnCallDutyPolicyExecutionLog = data.run;
    const projectId: ObjectID = run.projectId!;
    const postedAtFilter: Record<string, unknown> = data.since
      ? { postedAt: QueryHelper.greaterThanEqualTo(data.since) }
      : {};

    if (run.triggeredByIncidentId) {
      const items: Array<IncidentFeed> = await IncidentFeedService.findBy({
        query: {
          incidentId: run.triggeredByIncidentId,
          projectId: projectId,
          incidentFeedEventType: IncidentFeedEventType.OnCallPolicy,
          ...postedAtFilter,
        },
        select: {
          _id: true,
          feedInfoInMarkdown: true,
          postedAt: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      return items || [];
    }

    if (run.triggeredByAlertId) {
      const items: Array<AlertFeed> = await AlertFeedService.findBy({
        query: {
          alertId: run.triggeredByAlertId,
          projectId: projectId,
          alertFeedEventType: AlertFeedEventType.OnCallPolicy,
          ...postedAtFilter,
        },
        select: {
          _id: true,
          feedInfoInMarkdown: true,
          postedAt: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      return items || [];
    }

    if (run.triggeredByAlertEpisodeId) {
      const items: Array<AlertEpisodeFeed> =
        await AlertEpisodeFeedService.findBy({
          query: {
            alertEpisodeId: run.triggeredByAlertEpisodeId,
            projectId: projectId,
            alertEpisodeFeedEventType: AlertEpisodeFeedEventType.OnCallPolicy,
            ...postedAtFilter,
          },
          select: {
            _id: true,
            feedInfoInMarkdown: true,
            postedAt: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      return items || [];
    }

    if (run.triggeredByIncidentEpisodeId) {
      const items: Array<IncidentEpisodeFeed> =
        await IncidentEpisodeFeedService.findBy({
          query: {
            incidentEpisodeId: run.triggeredByIncidentEpisodeId,
            projectId: projectId,
            incidentEpisodeFeedEventType:
              IncidentEpisodeFeedEventType.OnCallPolicy,
            ...postedAtFilter,
          },
          select: {
            _id: true,
            feedInfoInMarkdown: true,
            postedAt: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      return items || [];
    }

    return [];
  }

  private static parseDate(
    value: Date | string | undefined | null,
  ): Date | undefined {
    if (!value) {
      return undefined;
    }

    const parsed: Date = OneUptimeDate.fromString(value);

    return isNaN(parsed.getTime()) ? undefined : parsed;
  }
}
