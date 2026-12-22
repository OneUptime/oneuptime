import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * #12431: WHAT THE INCIDENTS AND ALERTS LISTS READ ON THEIR OWN.
 *
 * Active Incidents and Active Alerts read their page again every 20 seconds
 * on top of the live rows (useLiveRows), and each read - theirs, or the
 * live rows' - read the rows' owners again: 9 requests a minute a tab with
 * nothing changing. The queue's poll is now the shared two-minute safety
 * net (LiveRows' ACTIVE_QUEUE_POLL_INTERVAL_IN_MS), and both tables tell
 * the owners hook which reads were the list's own, so it keeps the owners
 * of the same rows (useResourceOwners' OWNERS_KEPT_FOR_IN_MS).
 *
 * Behaviour is exercised in Common/Tests: BaseModelTableLivePoll.test.tsx
 * (the poll, and what onFetchSuccess is told) and
 * ResourceOwnersKeptThroughLiveReads.test.tsx (the owners). What is pinned
 * here is the two tables' wiring, which those suites cannot see. Sources
 * are comment-stripped and whitespace-squashed first, so a re-wrap does not
 * fail it.
 */

const COMPONENTS: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Components",
);

function readSource(relativePath: string): string {
  return fs
    .readFileSync(path.join(COMPONENTS, relativePath), "utf8")
    .replace(/\{\/\*[\s\S]*?\*\/\}/g, " ")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

const TABLES: Array<[string, string]> = [
  ["Incidents", "Incident/IncidentsTable.tsx"],
  ["Alerts", "Alert/AlertsTable.tsx"],
];

describe.each(TABLES)("the %s table", (_name: string, file: string) => {
  const source: string = readSource(file);

  test("its active queue polls at the shared safety net's pace, and no other list polls", () => {
    expect(source).toContain(
      'import { ACTIVE_QUEUE_POLL_INTERVAL_IN_MS } from "Common/UI/Components/ModelTable/LiveRows";',
    );
    expect(source).toContain(
      "livePollIntervalInMs={ props.isActiveQueue ? ACTIVE_QUEUE_POLL_INTERVAL_IN_MS : undefined }",
    );
    // No pace of its own.
    expect(source).not.toMatch(/const ACTIVE_QUEUE_POLL_INTERVAL_IN_MS/);
    expect(source).not.toMatch(/livePollIntervalInMs=\{\s*\d/);
  });

  test("it tells the owners hook whether a read was the list's own", () => {
    expect(source).toContain(
      "onResourcesFetched(data, { isBackground: read?.isBackground });",
    );
    expect(source).not.toMatch(/onResourcesFetched\(data\);/);
  });
});
