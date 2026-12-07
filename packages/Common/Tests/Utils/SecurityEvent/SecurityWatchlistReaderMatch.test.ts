import { describe, expect, test } from "@jest/globals";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { MonitorStepSecurityEventsMonitorUtil } from "../../../Types/Monitor/MonitorStepSecurityEventsMonitor";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import { SecurityWatchlistFilter } from "../../../Types/SecurityEvent/SecurityWatchlistFilter";
import {
  SecurityWatchlistReadersByKey,
  toSecurityWatchlistReadersAnswerJSON,
} from "../../../Types/SecurityEvent/SecurityWatchlistReaders";
import {
  WATCHLIST_READING_HUNT_TEXT,
  WATCHLIST_READING_MONITOR_TEXT,
  WATCHLIST_READING_RULE_TEXT,
  WatchlistReadingHunt,
  WatchlistReadingMonitor,
  addHuntReaders,
  addMonitorReaders,
  addRuleReaders,
  collectWatchlistReaders,
  getMonitorWatchlistNames,
} from "../../../Utils/SecurityEvent/SecurityWatchlistReaderMatch";
import { WatchlistReadingRule } from "../../../Utils/SecurityEvent/Sigma/SigmaWatchlists";

/*
 * WHICH RULES, MONITORS AND HUNTS READ EACH WATCHLIST (#12433).
 *
 * What the Watchlists pages ran in the browser to fill Read By, shared now
 * with the server that runs it for them
 * (SecurityWatchlistReadersQuery): the same records give the same readers,
 * in the same order. And the texts the server narrows its reads by are in
 * every record that reads a list, whatever their case: a record without
 * one reads none.
 */

function ruleYaml(lines: Array<string>): string {
  return [
    "title: a rule",
    "logsource:",
    "  product: okta",
    "detection:",
    ...lines,
    "  condition: selection",
  ].join("\n");
}

function rule(
  id: string,
  name: string,
  sigmaRuleYaml: string | undefined,
): WatchlistReadingRule {
  return { id, name, sigmaRuleYaml };
}

function stepsWith(
  filters: Array<Partial<SecurityWatchlistFilter> | Record<string, unknown>>,
): MonitorSteps {
  const step: MonitorStep = new MonitorStep();
  step.setSecurityEventsMonitor({
    ...MonitorStepSecurityEventsMonitorUtil.getDefault(),
    watchlistFilters: filters as Array<SecurityWatchlistFilter>,
  });

  const steps: MonitorSteps = new MonitorSteps();
  steps.setMonitorStepsInstanceArray([step]);
  return steps;
}

function monitor(
  id: string,
  name: string,
  monitorSteps: MonitorSteps | undefined,
): WatchlistReadingMonitor {
  return { id, name, monitorSteps };
}

function hunt(
  id: string,
  name: string,
  searchQuery: string | undefined,
): WatchlistReadingHunt {
  return { id, name, searchQuery };
}

// A monitor's steps as Postgres writes the stored jsonb out, folded as ILIKE compares them.
function storedText(steps: MonitorSteps): string {
  return JSON.stringify(
    MonitorSteps.toDatabaseJSON(steps.toJSON()),
  ).toLowerCase();
}

const RULES: Array<WatchlistReadingRule> = [
  rule(
    "r1",
    "VIP sign-in from a new country",
    ruleYaml(["  selection:", "    principalUser|expand: '%vip_users%'"]),
  ),
  rule(
    "r2",
    "VIP MFA reset",
    ruleYaml(["  selection:", "    principalUser|expand: '%VIP_USERS%'"]),
  ),
  // Two lists in one field.
  rule(
    "r3",
    "Admin from outside",
    ruleYaml([
      "  selection:",
      "    principalIp|expand:",
      "      - '%admin_addresses%'",
      "      - '%vip_users%'",
    ]),
  ),
  rule("r4", "No list", ruleYaml(["  selection:", "    principalUser: bob"])),
  rule("r5", "Being typed", "detection: [unclosed"),
  rule("r6", "No YAML", undefined),
];

const MONITORS: Array<WatchlistReadingMonitor> = [
  monitor(
    "m1",
    "VIP failures",
    stepsWith([
      { field: "principalUser", watchlist: "vip_users" },
      // The same list again, in another case: once.
      { field: "targetUser", watchlist: "VIP_Users", isNotOnList: true },
      { field: "principalIp", watchlist: "admin_addresses" },
    ]),
  ),
  // A row that names no list, and one whose name no list can have.
  monitor(
    "m2",
    "Half-written",
    stepsWith([
      { field: "principalUser", watchlist: "" },
      { field: "principalUser", watchlist: "not a name!" },
    ]),
  ),
  monitor("m3", "No filters", stepsWith([])),
  monitor("m4", "No steps", undefined),
];

const HUNTS: Array<WatchlistReadingHunt> = [
  hunt("h1", "Weekly admin review", "-ip:%ADMIN_ADDRESSES% severity:High"),
  hunt("h2", "VIP watch", "user:%vip_users% user:%vip_users%"),
  hunt("h3", "Plain search", "severity:High user:alice"),
  hunt("h4", "A percentage, never a list", "message:100%"),
  hunt("h5", "Nothing", undefined),
];

describe("what reads each watchlist", () => {
  test("a list's readers are its rules, then its monitors, then its hunts, each in the order given, whatever case names it", () => {
    const readersByKey: SecurityWatchlistReadersByKey = collectWatchlistReaders(
      { rules: RULES, monitors: MONITORS, hunts: HUNTS },
    );

    expect(toSecurityWatchlistReadersAnswerJSON(readersByKey)).toEqual({
      lists: [
        {
          key: "vip_users",
          readers: [
            {
              kind: "Detection Rule",
              id: "r1",
              name: "VIP sign-in from a new country",
            },
            { kind: "Detection Rule", id: "r2", name: "VIP MFA reset" },
            { kind: "Detection Rule", id: "r3", name: "Admin from outside" },
            { kind: "Monitor", id: "m1", name: "VIP failures" },
            { kind: "Hunt", id: "h2", name: "VIP watch" },
          ],
        },
        {
          key: "admin_addresses",
          readers: [
            { kind: "Detection Rule", id: "r3", name: "Admin from outside" },
            { kind: "Monitor", id: "m1", name: "VIP failures" },
            { kind: "Hunt", id: "h1", name: "Weekly admin review" },
          ],
        },
      ],
    });
  });

  test("added a page at a time, the readers are the same as read at once", () => {
    const atOnce: SecurityWatchlistReadersByKey = collectWatchlistReaders({
      rules: RULES,
      monitors: MONITORS,
      hunts: HUNTS,
    });

    const byPages: SecurityWatchlistReadersByKey = new Map();

    for (let start: number = 0; start < RULES.length; start += 2) {
      addRuleReaders(byPages, RULES.slice(start, start + 2));
    }

    for (let start: number = 0; start < MONITORS.length; start += 3) {
      addMonitorReaders(byPages, MONITORS.slice(start, start + 3));
    }

    for (let start: number = 0; start < HUNTS.length; start += 1) {
      addHuntReaders(byPages, HUNTS.slice(start, start + 1));
    }

    expect(byPages).toEqual(atOnce);
  });

  test("nothing reads anything: no list", () => {
    expect(
      collectWatchlistReaders({
        rules: [RULES[3]!, RULES[4]!, RULES[5]!],
        monitors: [MONITORS[1]!, MONITORS[2]!, MONITORS[3]!],
        hunts: [HUNTS[2]!, HUNTS[3]!, HUNTS[4]!],
      }).size,
    ).toBe(0);
  });

  test("a monitor's lists: each once, as its first row writes it, rows that name no list left out", () => {
    expect(getMonitorWatchlistNames(MONITORS[0]!)).toEqual([
      "vip_users",
      "admin_addresses",
    ]);
    expect(getMonitorWatchlistNames(MONITORS[1]!)).toEqual([]);
    expect(getMonitorWatchlistNames(MONITORS[2]!)).toEqual([]);
    expect(getMonitorWatchlistNames(MONITORS[3]!)).toEqual([]);
    expect(getMonitorWatchlistNames({})).toEqual([]);
  });
});

describe("the texts the server narrows its reads by", () => {
  test("they are what each kind of record writes when it reads a list", () => {
    expect(WATCHLIST_READING_RULE_TEXT).toBe("|expand");
    expect(WATCHLIST_READING_MONITOR_TEXT).toBe('"watchlist"');
    expect(WATCHLIST_READING_HUNT_TEXT).toBe("%");
  });

  test("every rule that reads a list writes the modifier", () => {
    const readers: Set<string> = new Set(
      Array.from(collectWatchlistReaders({ rules: RULES }).values())
        .flat()
        .map((reader: { id: string }): string => {
          return reader.id;
        }),
    );

    expect(readers.size).toBeGreaterThan(0);

    for (const candidate of RULES) {
      if (readers.has(candidate.id)) {
        expect((candidate.sigmaRuleYaml || "").toLowerCase()).toContain(
          WATCHLIST_READING_RULE_TEXT,
        );
      }
    }
  });

  test("every monitor that reads a list holds a row's list in its stored steps, and one with no rows does not", () => {
    for (const candidate of MONITORS) {
      if (!candidate.monitorSteps) {
        continue;
      }

      const text: string = storedText(candidate.monitorSteps);

      if (getMonitorWatchlistNames(candidate).length > 0) {
        expect(text).toContain(WATCHLIST_READING_MONITOR_TEXT);
      }
    }

    // The filters' own key is not a row's: a monitor without rows is no candidate.
    expect(storedText(MONITORS[2]!.monitorSteps!)).toContain(
      '"watchlistfilters"',
    );
    expect(storedText(MONITORS[2]!.monitorSteps!)).not.toContain(
      WATCHLIST_READING_MONITOR_TEXT,
    );
  });

  test("every hunt that reads a list holds a list's mark", () => {
    for (const candidate of HUNTS) {
      if (collectWatchlistReaders({ rules: [], hunts: [candidate] }).size > 0) {
        expect(candidate.searchQuery || "").toContain(
          WATCHLIST_READING_HUNT_TEXT,
        );
      }
    }
  });
});
