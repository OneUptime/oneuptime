import LinkedAffectedResources, {
  LinkedAffectedResource,
} from "../../../../Server/Utils/AffectedResources/LinkedAffectedResources";
import WorkspaceSummaryWindowTally, {
  SUMMARY_LIST_LIMIT,
  SummaryTimelineData,
} from "../../../../Server/Utils/Workspace/WorkspaceSummaryWindowTally";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A WORKSPACE SUMMARY KEEPS OF ITS WINDOW, A PAGE AT A TIME (#12328).
 *
 * The counts, breakdowns and means come out as they did when the summary
 * counted every record of its window in one go; the list keeps the first
 * records only; the resources the records link to are named in the order
 * one read of them all names them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12328000-0000-4000-8000-00000000aaaa",
);

function at(minutes: number): Date {
  return new Date(Date.UTC(2026, 10, 20, 9, 0) + minutes * 60 * 1000);
}

describe("WorkspaceSummaryWindowTally", () => {
  test("counts every record, and the breakdowns in the order each name was first seen", () => {
    const tally: WorkspaceSummaryWindowTally<string> =
      new WorkspaceSummaryWindowTally<string>();

    const records: Array<[string, boolean, string, string]> = [
      ["a", false, "Minor", "Created"],
      ["b", true, "Critical", "Resolved"],
      ["c", false, "Minor", "Acknowledged"],
      ["d", true, "Unknown", "Resolved"],
      ["e", false, "Critical", "Created"],
    ];

    for (const [record, isResolved, severity, state] of records) {
      tally.add({ record, isResolved, severity, state });
    }

    expect(tally.total).toBe(5);
    expect(tally.resolved).toBe(2);
    expect(Array.from(tally.bySeverity.entries())).toEqual([
      ["Minor", 2],
      ["Critical", 2],
      ["Unknown", 1],
    ]);
    expect(Array.from(tally.byState.entries())).toEqual([
      ["Created", 2],
      ["Resolved", 2],
      ["Acknowledged", 1],
    ]);
  });

  test("lists the first 50 records it is given, and counts the rest", () => {
    const tally: WorkspaceSummaryWindowTally<number> =
      new WorkspaceSummaryWindowTally<number>();

    for (let record: number = 0; record < 130; record++) {
      tally.add({
        record: record,
        isResolved: false,
        severity: "Unknown",
        state: "Created",
        timeline: { declaredAt: at(0), ackAt: at(record % 7) },
      });
    }

    expect(SUMMARY_LIST_LIMIT).toBe(50);
    expect(
      tally.listed.map((listed: { record: number }) => {
        return listed.record;
      }),
    ).toEqual(
      Array.from({ length: 50 }, (_: unknown, index: number) => {
        return index;
      }),
    );
    // What each listed record's timeline said is kept with it.
    expect(tally.listed[3]!.timeline).toEqual({
      declaredAt: at(0),
      ackAt: at(3),
    });
    expect(tally.total).toBe(130);
    expect(tally.notListed).toBe(80);
    // The mean is of all 130, not of the 50 listed.
    expect(tally.average("ack")).toEqual({
      avg: Math.round(
        Array.from({ length: 130 }, (_: unknown, index: number) => {
          return index % 7;
        }).reduce((sum: number, minutes: number) => {
          return sum + minutes;
        }, 0) / 130,
      ),
      count: 130,
    });
  });

  test("a list of no records keeps none", () => {
    const tally: WorkspaceSummaryWindowTally<string> =
      new WorkspaceSummaryWindowTally<string>(0);

    tally.add({ record: "a", isResolved: false, severity: "", state: "" });

    expect(tally.listed).toEqual([]);
    expect(tally.notListed).toBe(1);
  });

  test("the means: acknowledged when first acknowledged, or when resolved without being acknowledged", () => {
    const tally: WorkspaceSummaryWindowTally<string> =
      new WorkspaceSummaryWindowTally<string>();

    const add: (timeline: SummaryTimelineData | undefined) => void = (
      timeline: SummaryTimelineData | undefined,
    ): void => {
      tally.add({
        record: "x",
        isResolved: false,
        severity: "",
        state: "",
        timeline: timeline,
      });
    };

    add({ declaredAt: at(0), ackAt: at(10), resolvedAt: at(60) });
    // Resolved without being acknowledged first: resolving acknowledged it.
    add({ declaredAt: at(0), resolvedAt: at(20) });
    // Never acknowledged nor resolved: in neither mean.
    add({ declaredAt: at(0) });
    // No time it was declared: in neither mean.
    add({ ackAt: at(1), resolvedAt: at(2) });
    // No timeline read (the summary shows no means): in neither.
    add(undefined);

    expect(tally.average("ack")).toEqual({ avg: 15, count: 2 });
    expect(tally.average("resolve")).toEqual({ avg: 40, count: 2 });
  });

  test("an episode's minutes to resolve count towards the mean time to resolve", () => {
    const tally: WorkspaceSummaryWindowTally<string> =
      new WorkspaceSummaryWindowTally<string>();

    for (const minutesToResolve of [10, 11, undefined, 11]) {
      tally.add({
        record: "episode",
        isResolved: minutesToResolve !== undefined,
        severity: "",
        state: "",
        minutesToResolve: minutesToResolve,
      });
    }

    // 32 / 3 = 10.67, in whole minutes.
    expect(tally.average("resolve")).toEqual({ avg: 11, count: 3 });
    expect(tally.average("ack")).toEqual({ avg: 0, count: 0 });
    expect(tally.resolved).toBe(3);
  });

  /*
   * A page's resources are what LinkedAffectedResources.collect lists of
   * the page's records. Added page after page, they come out as collect
   * lists them for every record of the window at once: monitors first,
   * then hosts, each kind in the order of the records, each resource once.
   */
  test("names the resources of every page as one read of every record names them", () => {
    const monitor: (id: number, name: string) => Record<string, unknown> = (
      id: number,
      name: string,
    ): Record<string, unknown> => {
      return {
        _id: `12328000-0000-4000-8000-${String(id).padStart(12, "0")}`,
        name,
        projectId: PROJECT_ID,
      };
    };

    const records: Array<{
      _id: string;
      projectId: ObjectID;
      monitors?: Array<Record<string, unknown>>;
      hosts?: Array<Record<string, unknown>>;
    }> = [
      {
        _id: "r1",
        projectId: PROJECT_ID,
        monitors: [monitor(1, "Search")],
        hosts: [monitor(11, "web-01")],
      },
      {
        _id: "r2",
        projectId: PROJECT_ID,
        monitors: [monitor(2, "Payments"), monitor(1, "Search")],
      },
      { _id: "r3", projectId: PROJECT_ID, hosts: [monitor(12, "db-01")] },
      {
        _id: "r4",
        projectId: PROJECT_ID,
        monitors: [monitor(3, "Checkout")],
        hosts: [monitor(11, "web-01"), monitor(13, "Search")],
      },
      { _id: "r5", projectId: PROJECT_ID, monitors: [monitor(2, "Payments")] },
    ];

    const atOnce: Array<LinkedAffectedResource> =
      LinkedAffectedResources.collect({
        projectId: PROJECT_ID,
        records: records,
      });

    for (const pageSize of [1, 2, 3, 5]) {
      const tally: WorkspaceSummaryWindowTally<string> =
        new WorkspaceSummaryWindowTally<string>();

      for (let start: number = 0; start < records.length; start += pageSize) {
        tally.addResources(
          LinkedAffectedResources.collect({
            projectId: PROJECT_ID,
            records: records.slice(start, start + pageSize),
          }),
        );
      }

      expect(tally.getResources()).toEqual(atOnce);
      expect(
        LinkedAffectedResources.getNames({ resources: tally.getResources() }),
      ).toEqual(["Search", "Payments", "Checkout", "web-01", "db-01"]);
    }
  });
});
