import {
  WatchlistReader,
  WatchlistReaderKind,
} from "./SecurityWatchlistFilter";
import { getSecurityWatchlistNameKey } from "./SecurityWatchlist";

/*
 * WHAT READS EACH OF A PROJECT'S WATCHLISTS, AS THE SERVER ANSWERS IT.
 *
 * The Watchlists list says, in its Read By column, which detection rules,
 * Security Events monitors and hunts read each list, and a list's page says
 * it in About This List. Both pages read every rule with its YAML, every
 * Security Events monitor with its steps and every hunt with its search -
 * the first 10,000 of each - to find the few that name a list.
 *
 * They ask the server now (#12433): POST /security-watchlist/readers
 * answers each list's readers by its name key, among the records the
 * reader may read (Server/Utils/SecurityEvent/Watchlists/
 * SecurityWatchlistReadersQuery); the matching itself is
 * Utils/SecurityEvent/SecurityWatchlistReaderMatch's, as the pages ran it.
 *
 * Plain data, free of React, of the API client and of the parsers, so the
 * server, the pages and their tests share it.
 */

// Where the Watchlists pages ask, under the watchlists' API path.
export const SECURITY_WATCHLIST_READERS_PATH: string = "/readers";

// What reads each list, by its name key (getSecurityWatchlistNameKey).
export type SecurityWatchlistReadersByKey = Map<string, Array<WatchlistReader>>;

// One reader of the answer: what Read By names and links.
export interface SecurityWatchlistReaderJSON {
  kind: WatchlistReaderKind;
  id: string;
  name: string;
}

// One list of the answer: its name key, and what reads it, in order.
export interface SecurityWatchlistReadersEntryJSON {
  key: string;
  readers: Array<SecurityWatchlistReaderJSON>;
}

// The answer: every list something reads.
export interface SecurityWatchlistReadersAnswerJSON {
  lists: Array<SecurityWatchlistReadersEntryJSON>;
}

const READER_KINDS: ReadonlySet<string> = new Set(
  Object.values(WatchlistReaderKind),
);

// A reader, added under the key of the list it names.
export function addSecurityWatchlistReader(
  readersByKey: SecurityWatchlistReadersByKey,
  name: string,
  reader: WatchlistReader,
): void {
  const key: string = getSecurityWatchlistNameKey(name);
  const readers: Array<WatchlistReader> = readersByKey.get(key) || [];
  readers.push(reader);
  readersByKey.set(key, readers);
}

// The readers, as the answer carries them.
export function toSecurityWatchlistReadersAnswerJSON(
  readersByKey: ReadonlyMap<string, ReadonlyArray<WatchlistReader>>,
): SecurityWatchlistReadersAnswerJSON {
  const lists: Array<SecurityWatchlistReadersEntryJSON> = [];

  for (const [key, readers] of readersByKey) {
    lists.push({
      key,
      readers: readers.map(
        (reader: WatchlistReader): SecurityWatchlistReaderJSON => {
          return { kind: reader.kind, id: reader.id, name: reader.name };
        },
      ),
    });
  }

  return { lists };
}

/*
 * The readers an answer names, by name key, each list's in its order.
 * Anything that is not one (no key, a kind no reader has, no id) is left
 * out.
 */
export function readSecurityWatchlistReadersAnswer(
  data: unknown,
): SecurityWatchlistReadersByKey {
  const readersByKey: SecurityWatchlistReadersByKey = new Map();

  const lists: unknown =
    data && typeof data === "object" && !Array.isArray(data)
      ? (data as Record<string, unknown>)["lists"]
      : undefined;

  if (!Array.isArray(lists)) {
    return readersByKey;
  }

  for (const list of lists) {
    if (!list || typeof list !== "object" || Array.isArray(list)) {
      continue;
    }

    const key: unknown = (list as Record<string, unknown>)["key"];
    const readers: unknown = (list as Record<string, unknown>)["readers"];

    if (typeof key !== "string" || !key || !Array.isArray(readers)) {
      continue;
    }

    for (const reader of readers) {
      if (!reader || typeof reader !== "object" || Array.isArray(reader)) {
        continue;
      }

      const kind: unknown = (reader as Record<string, unknown>)["kind"];
      const id: unknown = (reader as Record<string, unknown>)["id"];
      const name: unknown = (reader as Record<string, unknown>)["name"];

      if (
        typeof kind !== "string" ||
        !READER_KINDS.has(kind) ||
        typeof id !== "string" ||
        !id
      ) {
        continue;
      }

      addSecurityWatchlistReader(readersByKey, key, {
        kind: kind as WatchlistReaderKind,
        id,
        name: typeof name === "string" ? name : "",
      });
    }
  }

  return readersByKey;
}
