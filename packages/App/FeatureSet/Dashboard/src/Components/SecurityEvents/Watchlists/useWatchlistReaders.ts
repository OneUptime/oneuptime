import ObjectID from "Common/Types/ObjectID";
import { WatchlistReader } from "Common/Types/SecurityEvent/SecurityWatchlistFilter";
import { SecurityWatchlistReadersByKey } from "Common/Types/SecurityEvent/SecurityWatchlistReaders";
import { useEffect, useState } from "react";
import SecurityWatchlistReadersApi from "./SecurityWatchlistReadersApi";

export interface WatchlistReadersResult {
  // What reads each list, by its name key (getSecurityWatchlistNameKey).
  readersByKey: Map<string, Array<WatchlistReader>>;
  isLoaded: boolean;
  // The rules could not be read: lists show without their readers.
  hasError: boolean;
}

/*
 * What reads each of the project's watchlists, by name, as the server
 * counts it when a list is renamed or deleted
 * (SecurityWatchlists.findReaders): its detection rules' `expand` values,
 * its Security Events monitors' watchlist filters and its hunts' searches
 * (`user:%vip_users%`). The Watchlists list shows them in its Read By
 * column, and a list's page in About This List.
 *
 * The server finds them (#12433, SecurityWatchlistReadersApi): the pages
 * read every rule, monitor and hunt of the project to match them here. The
 * rules are the list's own business, read by every Security role: when
 * they cannot be read the readers are not known. Monitors and hunts are
 * read when the reader may read them, and left out when not.
 */
export default function useWatchlistReaders(
  projectId: ObjectID | null,
  refreshKey?: string | undefined,
): WatchlistReadersResult {
  const [result, setResult] = useState<WatchlistReadersResult>({
    readersByKey: new Map(),
    isLoaded: false,
    hasError: false,
  });

  useEffect(() => {
    if (!projectId) {
      return () => {};
    }

    let isCurrent: boolean = true;

    const read: () => Promise<void> = async (): Promise<void> => {
      let readersByKey: SecurityWatchlistReadersByKey;

      try {
        readersByKey = await SecurityWatchlistReadersApi.read();
      } catch {
        if (isCurrent) {
          setResult({
            readersByKey: new Map(),
            isLoaded: true,
            hasError: true,
          });
        }

        return;
      }

      if (!isCurrent) {
        return;
      }

      setResult({
        readersByKey,
        isLoaded: true,
        hasError: false,
      });
    };

    void read();

    return () => {
      isCurrent = false;
    };
  }, [projectId?.toString(), refreshKey]);

  return result;
}
