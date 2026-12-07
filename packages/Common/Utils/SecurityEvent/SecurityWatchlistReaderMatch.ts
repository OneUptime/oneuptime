import MonitorStep from "../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../Types/Monitor/MonitorSteps";
import {
  SECURITY_WATCHLIST_MODIFIER,
  SECURITY_WATCHLIST_PLACEHOLDER_MARK,
  getSecurityWatchlistNameKey,
  isSecurityWatchlistName,
} from "../../Types/SecurityEvent/SecurityWatchlist";
import {
  WatchlistReaderKind,
  readSecurityWatchlistFilters,
} from "../../Types/SecurityEvent/SecurityWatchlistFilter";
import {
  SecurityWatchlistReadersByKey,
  addSecurityWatchlistReader,
} from "../../Types/SecurityEvent/SecurityWatchlistReaders";
import { getSecurityHuntWatchlistNames } from "./SecurityHuntSearch";
import {
  WatchlistReadingRule,
  getRulesReadingWatchlists,
} from "./Sigma/SigmaWatchlists";

/*
 * WHICH OF A PROJECT'S RULES, MONITORS AND HUNTS READ EACH WATCHLIST.
 *
 * A detection rule reads a list in its YAML (`principalUser|expand:
 * '%vip_users%'`), a Security Events monitor in its watchlist filters, a
 * hunt in its search (`user:%vip_users%`). The Watchlists pages say which
 * read each list (Read By); the server finds them for the pages (#12433,
 * Server/Utils/SecurityEvent/Watchlists/SecurityWatchlistReadersQuery),
 * with what the pages ran to find them, here.
 *
 * A list's readers are its rules, then its monitors, then its hunts, each
 * in the order given.
 */

// The slice of a Security Events monitor this reads.
export interface WatchlistReadingMonitor {
  id: string;
  name: string;
  monitorSteps?: MonitorSteps | undefined | null;
}

// The slice of a hunt this reads.
export interface WatchlistReadingHunt {
  id: string;
  name: string;
  searchQuery?: string | undefined | null;
}

/*
 * The texts a record holds, whatever their case, when it may read a list:
 * a rule's YAML writes the modifier (`|expand`, without which
 * readDetectionRuleWatchlistReferences reads nothing), a monitor's stored
 * steps a filter row's "watchlist" key, a hunt's search a list's mark (`%`,
 * without which getSecurityHuntWatchlistNames reads nothing). A record
 * without it reads no list; one with it is a candidate, never a reader.
 */
export const WATCHLIST_READING_RULE_TEXT: string = `|${SECURITY_WATCHLIST_MODIFIER}`;
export const WATCHLIST_READING_MONITOR_TEXT: string = '"watchlist"';
export const WATCHLIST_READING_HUNT_TEXT: string =
  SECURITY_WATCHLIST_PLACEHOLDER_MARK;

/*
 * The lists a Security Events monitor's steps read, by name, each once:
 * its watchlist filters (Types/SecurityEvent/SecurityWatchlistFilter).
 */
export function getMonitorWatchlistNames(monitor: {
  monitorSteps?: MonitorSteps | undefined | null;
}): Array<string> {
  const names: Array<string> = [];
  const seen: Set<string> = new Set();

  for (const step of monitor.monitorSteps?.data?.monitorStepsInstanceArray ||
    []) {
    for (const filter of readSecurityWatchlistFilters(
      (step as MonitorStep).data?.securityEventsMonitor?.watchlistFilters,
    )) {
      const key: string = getSecurityWatchlistNameKey(filter.watchlist);

      if (isSecurityWatchlistName(filter.watchlist) && !seen.has(key)) {
        seen.add(key);
        names.push(filter.watchlist);
      }
    }
  }

  return names;
}

// The rules that read each list, added under its key.
export function addRuleReaders(
  readersByKey: SecurityWatchlistReadersByKey,
  rules: ReadonlyArray<WatchlistReadingRule>,
): void {
  for (const [key, readers] of getRulesReadingWatchlists(rules)) {
    for (const reader of readers) {
      addSecurityWatchlistReader(readersByKey, key, {
        kind: WatchlistReaderKind.DetectionRule,
        id: reader.id,
        name: reader.name,
      });
    }
  }
}

// The monitors that read each list, added under its key.
export function addMonitorReaders(
  readersByKey: SecurityWatchlistReadersByKey,
  monitors: ReadonlyArray<WatchlistReadingMonitor>,
): void {
  for (const monitor of monitors) {
    for (const name of getMonitorWatchlistNames(monitor)) {
      addSecurityWatchlistReader(readersByKey, name, {
        kind: WatchlistReaderKind.Monitor,
        id: monitor.id,
        name: monitor.name,
      });
    }
  }
}

// The hunts that read each list, added under its key.
export function addHuntReaders(
  readersByKey: SecurityWatchlistReadersByKey,
  hunts: ReadonlyArray<WatchlistReadingHunt>,
): void {
  for (const hunt of hunts) {
    for (const name of getSecurityHuntWatchlistNames(hunt.searchQuery)) {
      addSecurityWatchlistReader(readersByKey, name, {
        kind: WatchlistReaderKind.Hunt,
        id: hunt.id,
        name: hunt.name,
      });
    }
  }
}

// What reads each list, of the rules, monitors and hunts given.
export function collectWatchlistReaders(data: {
  rules: ReadonlyArray<WatchlistReadingRule>;
  monitors?: ReadonlyArray<WatchlistReadingMonitor> | undefined;
  hunts?: ReadonlyArray<WatchlistReadingHunt> | undefined;
}): SecurityWatchlistReadersByKey {
  const readersByKey: SecurityWatchlistReadersByKey = new Map();

  addRuleReaders(readersByKey, data.rules);
  addMonitorReaders(readersByKey, data.monitors || []);
  addHuntReaders(readersByKey, data.hunts || []);

  return readersByKey;
}
