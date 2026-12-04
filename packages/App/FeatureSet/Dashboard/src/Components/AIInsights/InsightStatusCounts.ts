import {
  CountByGroupRow,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";

/*
 * THE TRIAGE STRIP'S NUMBERS IN ONE READ (#12442).
 *
 * The strip over the AI insights list says how many insights the filters
 * find, and how many of them are in each status. Each of its buckets asked
 * a count of its own: five requests with the same filters, and five scans,
 * on every change of a filter and after every triage action. It asks one
 * grouped count instead, of the insights the filters find by status, and
 * reads each bucket's number out of it (countInsightStatusBuckets).
 *
 * React-free, so tests read the same rule the strip follows.
 */
export const INSIGHT_STATUS_COUNTS_GROUP_BY: Array<"status"> = ["status"];

/*
 * Each bucket's number, by the bucket's value: the bucket of every insight
 * (allValue) counts every group, the status in no bucket and an insight
 * with no status among them, as its own count counted every insight the
 * filters find; each other bucket counts the group of its status.
 */
export const countInsightStatusBuckets: (data: {
  groups: ReadonlyArray<CountByGroupRow>;
  bucketValues: ReadonlyArray<string>;
  allValue: string;
}) => Record<string, number> = (data: {
  groups: ReadonlyArray<CountByGroupRow>;
  bucketValues: ReadonlyArray<string>;
  allValue: string;
}): Record<string, number> => {
  const counts: Record<string, number> = {};

  for (const value of data.bucketValues) {
    counts[value] = 0;
  }

  for (const group of data.groups) {
    if (data.bucketValues.includes(data.allValue)) {
      counts[data.allValue] = (counts[data.allValue] || 0) + group.count;
    }

    const status: CountByGroupValue | undefined = group.values["status"];

    if (
      typeof status === "string" &&
      status !== data.allValue &&
      data.bucketValues.includes(status)
    ) {
      counts[status] = (counts[status] || 0) + group.count;
    }
  }

  return counts;
};
