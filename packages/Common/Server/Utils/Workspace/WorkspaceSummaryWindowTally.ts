import OneUptimeDate from "../../../Types/Date";
import {
  LINKED_AFFECTED_RESOURCE_RELATIONS,
  LinkedAffectedResource,
} from "../AffectedResources/LinkedAffectedResources";

/*
 * When a record in a workspace summary was declared (or created), first
 * acknowledged and first resolved, and by whom - read from its state
 * timeline.
 */
export interface SummaryTimelineData {
  ackBy?: string | undefined;
  resolvedBy?: string | undefined;
  ackAt?: Date | undefined;
  resolvedAt?: Date | undefined;
  declaredAt?: Date | undefined;
}

/*
 * How many records a summary lists, newest first. A longer list ends with
 * a line saying how many more the period had, linking to them (#12328).
 * Slack takes 50 blocks a message, so a period of 60,000 alerts used to be
 * posted as 1,200 messages in every channel, one after another.
 */
export const SUMMARY_LIST_LIMIT: number = 50;

export interface SummaryListedRecord<TRecord> {
  record: TRecord;
  timeline: SummaryTimelineData | undefined;
}

/*
 * What a workspace summary keeps of its window while it reads the window a
 * page at a time (#12328): the counts, the breakdowns in the order their
 * names were first seen, the sums its means are made of, the resources the
 * records are linked to, and the first SUMMARY_LIST_LIMIT records for its
 * list, with what their timelines said. The records come in newest first,
 * the order the list has always had. Nothing else of a page is kept once
 * it is read, so the memory a summary needs does not grow with the number
 * of records in its window.
 *
 * Every figure comes out as it did when the summary read the whole window
 * at once and counted it in one go.
 */
export default class WorkspaceSummaryWindowTally<TRecord> {
  public total: number = 0;
  public resolved: number = 0;
  public readonly bySeverity: Map<string, number> = new Map<string, number>();
  public readonly byState: Map<string, number> = new Map<string, number>();
  public readonly listed: Array<SummaryListedRecord<TRecord>> = [];

  private readonly listLimit: number;

  private readonly sums: {
    ack: { minutes: number; count: number };
    resolve: { minutes: number; count: number };
  } = {
    ack: { minutes: 0, count: 0 },
    resolve: { minutes: 0, count: 0 },
  };

  // The resources by kind, each kind in the order its records came in; once each.
  private readonly resourcesByType: Map<string, Array<LinkedAffectedResource>> =
    new Map<string, Array<LinkedAffectedResource>>();
  private readonly resourcesSeen: Set<string> = new Set<string>();

  public constructor(listLimit: number = SUMMARY_LIST_LIMIT) {
    this.listLimit = Math.max(0, Math.floor(listLimit));
  }

  // How many of the period's records the list leaves out.
  public get notListed(): number {
    return this.total - this.listed.length;
  }

  public add(data: {
    record: TRecord;
    isResolved: boolean;
    severity: string;
    state: string;
    // An incident's or alert's, from its state timeline.
    timeline?: SummaryTimelineData | undefined;
    // An episode's: the minutes from its creation to its resolution.
    minutesToResolve?: number | undefined;
  }): void {
    this.total++;

    if (data.isResolved) {
      this.resolved++;
    }

    this.bySeverity.set(
      data.severity,
      (this.bySeverity.get(data.severity) || 0) + 1,
    );
    this.byState.set(data.state, (this.byState.get(data.state) || 0) + 1);

    const timeline: SummaryTimelineData | undefined = data.timeline;

    if (timeline?.declaredAt) {
      /*
       * Resolved without being acknowledged first: resolving it
       * acknowledged it.
       */
      const ackAt: Date | undefined = timeline.ackAt || timeline.resolvedAt;

      if (ackAt) {
        this.sums.ack.minutes += OneUptimeDate.getMinutesBetweenTwoDates(
          timeline.declaredAt,
          ackAt,
        );
        this.sums.ack.count++;
      }

      if (timeline.resolvedAt) {
        this.sums.resolve.minutes += OneUptimeDate.getMinutesBetweenTwoDates(
          timeline.declaredAt,
          timeline.resolvedAt,
        );
        this.sums.resolve.count++;
      }
    }

    if (data.minutesToResolve !== undefined) {
      this.sums.resolve.minutes += data.minutesToResolve;
      this.sums.resolve.count++;
    }

    if (this.listed.length < this.listLimit) {
      this.listed.push({ record: data.record, timeline: data.timeline });
    }
  }

  /*
   * The mean time to acknowledge or to resolve, in whole minutes, over the
   * records that were acknowledged or resolved - `count` of them.
   */
  public average(kind: "ack" | "resolve"): { avg: number; count: number } {
    const { minutes, count } = this.sums[kind];

    return { avg: count > 0 ? Math.round(minutes / count) : 0, count };
  }

  public addResources(resources: Array<LinkedAffectedResource>): void {
    for (const resource of resources) {
      const key: string = `${resource.type}:${resource.id}`;

      if (this.resourcesSeen.has(key)) {
        continue;
      }

      this.resourcesSeen.add(key);

      if (!this.resourcesByType.has(resource.type)) {
        this.resourcesByType.set(resource.type, []);
      }

      this.resourcesByType.get(resource.type)!.push(resource);
    }
  }

  /*
   * Every page's resources, as one read of every record of the window
   * listed them (LinkedAffectedResources.collect): kind by kind, in the
   * order of LINKED_AFFECTED_RESOURCE_RELATIONS, and within a kind in the
   * order the records came in - each record kind has one relation of a
   * kind.
   */
  public getResources(): Array<LinkedAffectedResource> {
    const types: Array<string> = [];

    for (const relation of LINKED_AFFECTED_RESOURCE_RELATIONS) {
      if (!types.includes(relation.type)) {
        types.push(relation.type);
      }
    }

    for (const type of this.resourcesByType.keys()) {
      if (!types.includes(type)) {
        types.push(type);
      }
    }

    return types.flatMap((type: string): Array<LinkedAffectedResource> => {
      return this.resourcesByType.get(type) || [];
    });
  }
}
